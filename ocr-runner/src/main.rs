use anyhow::{bail, Context, Result};
use image::{
    imageops::FilterType, metadata::Orientation, DynamicImage, ImageDecoder, ImageFormat,
    ImageReader, Limits, Rgb, RgbImage,
};
use oar_ocr::core::config::{OrtExecutionProvider, OrtSessionConfig};
use oar_ocr::core::verify_execution_provider;
use oar_ocr::oarocr::{OAROCRBuilder, ReadingOrder, TextRegion, OAROCR};
use oar_ocr::predictors::{
    LayoutDetectionConfig, LayoutDetectionElement, LayoutDetectionPredictor, TextDetectionConfig,
};
use oar_ocr::processors::{BoundingBox, LimitType};
use pdfium_render::prelude::{PdfPage, PdfRect, PdfRenderConfig, Pdfium};
use serde::Serialize;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use unicode_segmentation::UnicodeSegmentation;

const PDF_ENGINE_NAME: &str = "pdfium-text-layer+oar-ocr-v6";
const IMAGE_ENGINE_NAME: &str = "oar-ocr-v6";
const TEXT_LAYER_BOUNDS_VERSION: &str = "text-glyph-v2";
const OCR_CTC_BOUNDS_VERSION: &str = "ctc-word-v1";
const MAX_IMAGE_DIMENSION: u32 = 16_384;
const MAX_IMAGE_PIXELS: u64 = 40_000_000;
const MAX_IMAGE_DECODE_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug)]
struct Args {
    input: Option<PathBuf>,
    output_dir: Option<PathBuf>,
    json: Option<PathBuf>,
    lang: String,
    max_pages: usize,
    models_dir: Option<PathBuf>,
    extra_models_dir: Option<PathBuf>,
    model_tier: ModelTier,
    render_width: i32,
    ocr_max_side: i32,
    threads: usize,
    angle: bool,
    no_layout: bool,
    force_ocr: bool,
    device: DeviceMode,
    gpu_status: bool,
    render_page: Option<usize>,
    dpi: u32,
    out_png: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ModelTier {
    Auto,
    Small,
    Medium,
}

impl ModelTier {
    fn parse(value: &str) -> Result<Self> {
        match value {
            "auto" => Ok(Self::Auto),
            "small" => Ok(Self::Small),
            "medium" => Ok(Self::Medium),
            _ => bail!("invalid --model-tier: {value} (expected auto, small, or medium)"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DeviceMode {
    Auto,
    Cpu,
    DirectMl,
    WebGpu,
    CoreMl,
}

impl DeviceMode {
    fn parse(value: &str) -> Result<Self> {
        match value {
            "auto" => Ok(Self::Auto),
            "cpu" => Ok(Self::Cpu),
            "directml" => Ok(Self::DirectMl),
            "webgpu" => Ok(Self::WebGpu),
            "coreml" => Ok(Self::CoreMl),
            _ => bail!(
                "invalid --device: {value} (expected auto, cpu, directml, webgpu, or coreml)"
            ),
        }
    }
}

#[derive(Serialize)]
struct GpuStatus {
    status: &'static str,
    provider: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct OcrDocument {
    page_count: usize,
    truncated: bool,
    ocr_engine: String,
    lang: String,
    pages: Vec<OcrPage>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct OcrPage {
    page: usize,
    image_name: String,
    width: u32,
    height: u32,
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    bounds_version: Option<&'static str>,
    lines: Vec<OcrLine>,
    words: Vec<OcrWord>,
}

#[derive(Debug, Serialize, Clone)]
struct OcrWord {
    text: String,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    confidence: f32,
}

#[derive(Debug, Serialize)]
struct OcrLine {
    text: String,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    confidence: f32,
}

fn main() -> Result<()> {
    let args = parse_args()?;
    // Fast PDFium rasterization submode: execute before any ORT/OCR initialization.
    if let Some(page_number) = args.render_page {
        let input = args.input.as_ref().context("missing --input")?;
        let out_png = args.out_png.as_ref().context("missing --out-png")?;
        return render_single_pdf_page(input, page_number, args.dpi, out_png);
    }
    if args.gpu_status {
        return write_gpu_status(&args);
    }
    let input = args.input.as_ref().context("missing --input")?;
    let output_dir = args.output_dir.as_ref().context("missing --output-dir")?;
    let json_path = args.json.as_ref().context("missing --json")?;
    fs::create_dir_all(output_dir)
        .with_context(|| format!("failed to create output directory {}", output_dir.display()))?;

    let models_dir = args
        .models_dir
        .clone()
        .unwrap_or(runtime_root()?.join("models"));
    let (page_count, truncated, ocr_engine, pages) = if is_pdf_input(input) {
        process_pdf(input, output_dir, &models_dir, &args)?
    } else {
        process_image(input, output_dir, &models_dir, &args)?
    };

    let output = OcrDocument {
        page_count,
        truncated,
        ocr_engine,
        lang: args.lang,
        pages,
    };
    let json = serde_json::to_vec_pretty(&output).context("failed to serialize OCR JSON")?;
    fs::write(json_path, json)
        .with_context(|| format!("failed to write OCR JSON {}", json_path.display()))?;

    Ok(())
}

fn render_single_pdf_page(
    input: &Path,
    page_number: usize,
    dpi: u32,
    out_png: &Path,
) -> Result<()> {
    if page_number == 0 {
        bail!("--render-page must be 1-based (>= 1)");
    }
    if dpi == 0 {
        bail!("--dpi must be greater than 0");
    }
    let pdfium = load_pdfium()?;
    let document = pdfium
        .load_pdf_from_file(input, None)
        .with_context(|| format!("failed to load PDF {}", input.display()))?;
    let page_index = i32::try_from(page_number - 1).context("PDF page number out of range")?;
    let page = document
        .pages()
        .get(page_index)
        .with_context(|| format!("PDF page {page_number} not found in {}", input.display()))?;
    let page_w_pt = f64::from(page.width().value);
    let page_h_pt = f64::from(page.height().value);
    if !page_w_pt.is_finite() || !page_h_pt.is_finite() || page_w_pt <= 0.0 || page_h_pt <= 0.0 {
        bail!("PDF page {page_number} has invalid dimensions ({page_w_pt}x{page_h_pt})");
    }
    let mut scaled_w = page_w_pt * f64::from(dpi) / 72.0;
    let mut scaled_h = page_h_pt * f64::from(dpi) / 72.0;
    let max_dim = f64::from(MAX_IMAGE_DIMENSION);
    let max_side = scaled_w.max(scaled_h);
    if max_side > max_dim {
        let scale = max_dim / max_side;
        scaled_w *= scale;
        scaled_h *= scale;
    }
    let scaled_pixels = scaled_w * scaled_h;
    if scaled_pixels > MAX_IMAGE_PIXELS as f64 {
        let scale = (MAX_IMAGE_PIXELS as f64 / scaled_pixels).sqrt();
        scaled_w *= scale;
        scaled_h *= scale;
    }
    let mut target_w = (scaled_w.round() as u64).clamp(1, u64::from(MAX_IMAGE_DIMENSION));
    let mut target_h = (scaled_h.round() as u64).clamp(1, u64::from(MAX_IMAGE_DIMENSION));
    if target_w.saturating_mul(target_h) > MAX_IMAGE_PIXELS {
        let scale = (MAX_IMAGE_PIXELS as f64 / (target_w as f64 * target_h as f64)).sqrt();
        target_w =
            ((target_w as f64 * scale).floor() as u64).clamp(1, u64::from(MAX_IMAGE_DIMENSION));
        target_h =
            ((target_h as f64 * scale).floor() as u64).clamp(1, u64::from(MAX_IMAGE_DIMENSION));
    }
    let render_config = PdfRenderConfig::new()
        .set_target_width(target_w as i32)
        .set_maximum_height(target_h as i32);
    let rendered = page
        .render_with_config(&render_config)
        .with_context(|| format!("failed to render PDF page {page_number}"))?
        .as_image()
        .with_context(|| format!("failed to convert PDF page {page_number} to image"))?;
    let page_image = to_rgb_image(rendered);

    if let Some(parent) = out_png.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create output dir {}", parent.display()))?;
        }
    }
    let tmp_name = format!(
        ".{}.tmp.{}.png",
        out_png
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("page"),
        std::process::id()
    );
    let tmp_path = out_png.with_file_name(tmp_name);
    if let Err(save_err) = page_image.save_with_format(&tmp_path, ImageFormat::Png) {
        let _ = fs::remove_file(&tmp_path);
        return Err(save_err)
            .with_context(|| format!("failed to save temp page image {}", tmp_path.display()));
    }
    if let Err(rename_err) = fs::rename(&tmp_path, out_png) {
        if out_png.exists() {
            let _ = fs::remove_file(out_png);
            if fs::rename(&tmp_path, out_png).is_ok() {
                return Ok(());
            }
        }
        let _ = fs::remove_file(&tmp_path);
        return Err(rename_err).with_context(|| {
            format!(
                "failed to move rendered page {} to {}",
                tmp_path.display(),
                out_png.display()
            )
        });
    }
    Ok(())
}

fn is_pdf_input(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
}

fn process_pdf(
    input: &Path,
    output_dir: &Path,
    models_dir: &Path,
    args: &Args,
) -> Result<(usize, bool, String, Vec<OcrPage>)> {
    let pdfium = load_pdfium()?;
    let document = pdfium
        .load_pdf_from_file(input, None)
        .with_context(|| format!("failed to load PDF {}", input.display()))?;
    let page_count = document.pages().len() as usize;
    let limit = page_limit(args.max_pages, page_count);
    let truncated = limit < page_count;
    let render_config = PdfRenderConfig::new().set_target_width(args.render_width);
    let mut pages = Vec::with_capacity(limit);
    let mut ocr = None;

    for (index, page) in document.pages().iter().enumerate().take(limit) {
        let page_number = index + 1;
        let image_name = format!("pdf-page-{page_number:04}.png");
        let image_path = output_dir.join(&image_name);
        let rendered = page
            .render_with_config(&render_config)
            .with_context(|| format!("failed to render PDF page {page_number}"))?
            .as_image()
            .with_context(|| format!("failed to convert PDF page {page_number} to image"))?;
        let page_image = to_rgb_image(rendered);
        page_image
            .save_with_format(&image_path, ImageFormat::Png)
            .with_context(|| format!("failed to save page image {}", image_path.display()))?;

        let (lines, words, text, bounds_version) = if !args.force_ocr {
            match extract_pdf_text_layer(&page, page_image.width(), page_image.height())? {
                Some((lines, words, text)) => (lines, words, text, Some(TEXT_LAYER_BOUNDS_VERSION)),
                None => {
                    let ocr = ensure_ocr(&mut ocr, models_dir, args)?;
                    let (lines, words, text) = run_page_ocr(ocr, &page_image)
                        .with_context(|| format!("OCR failed on PDF page {page_number}"))?;
                    (lines, words, text, Some(OCR_CTC_BOUNDS_VERSION))
                }
            }
        } else {
            let ocr = ensure_ocr(&mut ocr, models_dir, args)?;
            let (lines, words, text) = run_page_ocr(ocr, &page_image)
                .with_context(|| format!("OCR failed on PDF page {page_number}"))?;
            (lines, words, text, Some(OCR_CTC_BOUNDS_VERSION))
        };
        pages.push(OcrPage {
            page: page_number,
            image_name,
            width: page_image.width(),
            height: page_image.height(),
            text,
            bounds_version,
            lines,
            words,
        });
    }

    Ok((page_count, truncated, PDF_ENGINE_NAME.to_string(), pages))
}

fn process_image(
    input: &Path,
    output_dir: &Path,
    models_dir: &Path,
    args: &Args,
) -> Result<(usize, bool, String, Vec<OcrPage>)> {
    let page_image = load_normalized_image(input, args.render_width as u32)?;
    let image_name = "ocr-page-0001.png".to_string();
    let image_path = output_dir.join(&image_name);
    page_image
        .save_with_format(&image_path, ImageFormat::Png)
        .with_context(|| format!("failed to save OCR image {}", image_path.display()))?;
    let ocr = load_ocr(models_dir, args, args.device)?;
    let (lines, words, text) = run_page_ocr(&ocr, &page_image)
        .with_context(|| format!("OCR failed on image {}", input.display()))?;
    let page = OcrPage {
        page: 1,
        image_name,
        width: page_image.width(),
        height: page_image.height(),
        text,
        bounds_version: Some(OCR_CTC_BOUNDS_VERSION),
        lines,
        words,
    };
    Ok((1, false, IMAGE_ENGINE_NAME.to_string(), vec![page]))
}

fn load_normalized_image(path: &Path, max_output_side: u32) -> Result<RgbImage> {
    let mut reader = ImageReader::open(path)
        .with_context(|| format!("failed to open image {}", path.display()))?
        .with_guessed_format()
        .with_context(|| format!("failed to identify image {}", path.display()))?;
    let format = reader.format().context("unsupported image format")?;
    if !matches!(
        format,
        ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP
    ) {
        bail!("unsupported image format: {format:?}");
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(MAX_IMAGE_DECODE_BYTES);
    reader.limits(limits);
    let mut decoder = reader
        .into_decoder()
        .with_context(|| format!("failed to decode image header {}", path.display()))?;
    let (width, height) = decoder.dimensions();
    validate_image_dimensions(width, height)?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let image = DynamicImage::from_decoder(decoder)
        .with_context(|| format!("failed to decode image {}", path.display()))?;
    Ok(normalize_decoded_image(image, orientation, max_output_side))
}

fn validate_image_dimensions(width: u32, height: u32) -> Result<()> {
    if width > MAX_IMAGE_DIMENSION || height > MAX_IMAGE_DIMENSION {
        bail!("image dimensions exceed the {MAX_IMAGE_DIMENSION}-pixel side limit");
    }
    if u64::from(width).saturating_mul(u64::from(height)) > MAX_IMAGE_PIXELS {
        bail!("image dimensions exceed the {MAX_IMAGE_PIXELS}-pixel safety limit");
    }
    Ok(())
}

fn normalize_decoded_image(
    mut image: DynamicImage,
    orientation: Orientation,
    max_output_side: u32,
) -> RgbImage {
    image.apply_orientation(orientation);
    if image.width().max(image.height()) > max_output_side {
        image = image.resize(max_output_side, max_output_side, FilterType::Lanczos3);
    }
    to_rgb_image(image)
}

fn parse_args() -> Result<Args> {
    let mut input = None;
    let mut output_dir = None;
    let mut json = None;
    let mut lang = "auto".to_string();
    let mut max_pages = 50usize;
    let mut models_dir = None;
    let mut extra_models_dir = None;
    let mut model_tier = ModelTier::Auto;
    let mut render_width = 1800i32;
    let mut ocr_max_side = 1800i32;
    let mut threads = 2usize;
    let mut angle = false;
    let mut no_layout = false;
    let mut force_ocr = false;
    let mut device = DeviceMode::Auto;
    let mut gpu_status = false;
    let mut render_page = None;
    let mut dpi = 150u32;
    let mut out_png = None;

    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--input" => input = Some(next_path(&mut args, "--input")?),
            "--output-dir" => output_dir = Some(next_path(&mut args, "--output-dir")?),
            "--json" => json = Some(next_path(&mut args, "--json")?),
            "--lang" => lang = next_value(&mut args, "--lang")?,
            "--max-pages" => max_pages = parse_next(&mut args, "--max-pages")?,
            "--models-dir" => models_dir = Some(next_path(&mut args, "--models-dir")?),
            "--extra-models-dir" => {
                extra_models_dir = Some(next_path(&mut args, "--extra-models-dir")?)
            }
            "--model-tier" => {
                model_tier = ModelTier::parse(&next_value(&mut args, "--model-tier")?)?
            }
            "--render-width" => render_width = parse_next(&mut args, "--render-width")?,
            "--ocr-max-side" => ocr_max_side = parse_next(&mut args, "--ocr-max-side")?,
            "--threads" => threads = parse_next(&mut args, "--threads")?,
            "--angle" => angle = true,
            "--no-layout" => no_layout = true,
            "--force-ocr" => force_ocr = true,
            "--device" => device = DeviceMode::parse(&next_value(&mut args, "--device")?)?,
            "--gpu-status" => gpu_status = true,
            "--render-page" => render_page = Some(parse_next(&mut args, "--render-page")?),
            "--dpi" => dpi = parse_next(&mut args, "--dpi")?,
            "--out-png" => out_png = Some(next_path(&mut args, "--out-png")?),
            "--help" | "-h" => {
                print_usage();
                std::process::exit(0);
            }
            unknown => bail!("unknown argument: {unknown}"),
        }
    }

    if threads == 0 {
        bail!("--threads must be greater than 0");
    }
    if let Some(page) = render_page {
        if page == 0 {
            bail!("--render-page must be at least 1");
        }
        if dpi == 0 {
            bail!("--dpi must be greater than 0");
        }
        input = Some(input.context("missing --input")?);
        out_png = Some(out_png.context("missing --out-png")?);
    } else if !gpu_status {
        input = Some(input.context("missing --input")?);
        output_dir = Some(output_dir.context("missing --output-dir")?);
        json = Some(json.context("missing --json")?);
        if render_width < 512 {
            bail!("--render-width must be at least 512");
        }
        if ocr_max_side < 512 {
            bail!("--ocr-max-side must be at least 512");
        }
    }

    Ok(Args {
        input,
        output_dir,
        json,
        lang,
        max_pages,
        models_dir,
        extra_models_dir,
        model_tier,
        render_width,
        ocr_max_side,
        threads,
        angle,
        no_layout,
        force_ocr,
        device,
        gpu_status,
        render_page,
        dpi,
        out_png,
    })
}

fn print_usage() {
    println!(
        "wordhunter-paddleocr --input input.pdf|image.jpg --output-dir pages --json ocr.json [--lang pl] [--max-pages 0] [--device auto|cpu|directml|webgpu|coreml] [--models-dir DIR] [--extra-models-dir DIR] [--model-tier auto|small|medium] [--angle] [--no-layout] [--force-ocr] (0 = all PDF pages)\nwordhunter-paddleocr --render-page 1 [--dpi 150] --input input.pdf --out-png page.png\nwordhunter-paddleocr --gpu-status [--models-dir DIR] [--extra-models-dir DIR]"
    );
}

fn page_limit(max_pages: usize, page_count: usize) -> usize {
    if max_pages == 0 {
        page_count
    } else {
        max_pages.min(page_count)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        dictionary_keys, expand_native_word_bounds, is_pdf_input, load_normalized_image,
        merge_native_words_using_plain_text, native_gap_without_space_is_word_break,
        native_space_is_word_break, native_text_layer_is_useful, normalize_decoded_image,
        page_limit, recognizer_candidates, recognizer_files, split_native_words_using_plain_text,
        validate_image_dimensions, DeviceMode, GpuStatus, OcrWord, PixelBounds,
        MAX_IMAGE_DIMENSION, MAX_IMAGE_PIXELS,
    };
    use image::{metadata::Orientation, DynamicImage, ImageBuffer, ImageFormat, Rgb};
    use serde_json::json;

    #[test]
    fn zero_max_pages_means_all_pages() {
        assert_eq!(page_limit(0, 260), 260);
        assert_eq!(page_limit(30, 260), 30);
    }

    #[test]
    fn distinguishes_pdf_from_image_inputs_case_insensitively() {
        assert!(is_pdf_input(std::path::Path::new("scan.PDF")));
        assert!(!is_pdf_input(std::path::Path::new("scan.jpg")));
        assert!(!is_pdf_input(std::path::Path::new("scan")));
    }

    #[test]
    fn normalizes_orientation_and_transparency_before_ocr() {
        let image = DynamicImage::ImageRgba8(
            ImageBuffer::from_vec(2, 1, vec![255, 0, 0, 0, 0, 0, 0, 255]).unwrap(),
        );

        let normalized = normalize_decoded_image(image, Orientation::Rotate90, 1800);

        assert_eq!(normalized.dimensions(), (1, 2));
        assert_eq!(normalized.get_pixel(0, 0).0, [255, 255, 255]);
        assert_eq!(normalized.get_pixel(0, 1).0, [0, 0, 0]);
    }

    #[test]
    fn rejects_oversized_image_dimensions_without_allocating_the_image() {
        assert!(validate_image_dimensions(MAX_IMAGE_DIMENSION + 1, 1).is_err());
        assert!(validate_image_dimensions(10_000, 5_000).is_err());
        assert!(validate_image_dimensions(2_000, 2_000).is_ok());
        assert_eq!(MAX_IMAGE_PIXELS, 40_000_000);
    }

    #[test]
    fn decodes_generated_jpeg_png_and_webp_and_rejects_corrupt_input() {
        let temp = tempfile::tempdir().unwrap();
        let image = DynamicImage::ImageRgb8(ImageBuffer::from_pixel(3, 2, Rgb([20, 40, 60])));
        for (name, format) in [
            ("fixture.jpg", ImageFormat::Jpeg),
            ("fixture.png", ImageFormat::Png),
            ("fixture.webp", ImageFormat::WebP),
        ] {
            let path = temp.path().join(name);
            image.save_with_format(&path, format).unwrap();
            assert_eq!(
                load_normalized_image(&path, 1800).unwrap().dimensions(),
                (3, 2)
            );
        }

        let corrupt = temp.path().join("corrupt.jpg");
        std::fs::write(&corrupt, b"not an image").unwrap();
        assert!(load_normalized_image(&corrupt, 1800).is_err());
    }

    #[test]
    fn parses_device_modes() {
        assert_eq!(DeviceMode::parse("auto").unwrap(), DeviceMode::Auto);
        assert_eq!(DeviceMode::parse("cpu").unwrap(), DeviceMode::Cpu);
        assert_eq!(DeviceMode::parse("directml").unwrap(), DeviceMode::DirectMl);
        assert_eq!(DeviceMode::parse("webgpu").unwrap(), DeviceMode::WebGpu);
        assert!(DeviceMode::parse("gpu").is_err());
    }

    #[test]
    fn serializes_gpu_status() {
        assert_eq!(
            serde_json::to_value(GpuStatus {
                status: "ready",
                provider: "webgpu"
            })
            .unwrap(),
            json!({ "status": "ready", "provider": "webgpu" })
        );
    }

    #[test]
    fn native_text_layer_requires_readable_word_boxes() {
        assert!(!native_text_layer_is_useful(&[]));
        assert!(!native_text_layer_is_useful(&[OcrWord {
            text: ".".to_string(),
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
            confidence: 1.0,
        }]));
        assert!(!native_text_layer_is_useful(&[OcrWord {
            text: "PDF".to_string(),
            x: 0.0,
            y: 0.0,
            width: 12.0,
            height: 8.0,
            confidence: 1.0,
        }]));
        assert!(native_text_layer_is_useful(&[OcrWord {
            text: "This page has a readable native text layer.".to_string(),
            x: 0.0,
            y: 0.0,
            width: 180.0,
            height: 12.0,
            confidence: 1.0,
        }]));
    }

    #[test]
    fn native_word_bounds_keep_vertical_position_on_pdf_text() {
        let bounds = expand_native_word_bounds(
            PixelBounds {
                left: 10.0,
                top: 20.0,
                right: 50.0,
                bottom: 40.0,
            },
            100,
            100,
        );

        assert!(bounds.left < 10.0);
        assert_eq!(bounds.top, 20.0);
        assert!(bounds.right > 50.0);
        assert_eq!(bounds.bottom, 40.0);
        assert!(bounds.bottom <= 100.0);
    }

    #[test]
    fn native_text_layer_merges_tiny_pdf_spaces_inside_words() {
        let previous = PixelBounds {
            left: 10.0,
            top: 20.0,
            right: 40.0,
            bottom: 30.0,
        };
        let next = PixelBounds {
            left: 40.8,
            top: 20.0,
            right: 82.0,
            bottom: 30.0,
        };

        assert!(!native_space_is_word_break(
            "Welt", previous, 'm', next, false
        ));
    }

    #[test]
    fn native_text_layer_merges_short_false_space_after_initial_letter() {
        let words = vec![
            test_word("W", 10.0, 20.0, 8.0, 10.0),
            test_word("eltmeisterschaftsstatus", 21.0, 20.0, 61.0, 10.0),
        ];
        let merged =
            merge_native_words_using_plain_text(words, "Rennen ohne Weltmeisterschaftsstatus");

        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].text, "Weltmeisterschaftsstatus");
    }

    #[test]
    fn native_text_layer_keeps_spaces_after_numbers() {
        let words = vec![
            test_word("1", 10.0, 20.0, 8.0, 10.0),
            test_word("Weltmeisterschaft", 21.0, 20.0, 61.0, 10.0),
        ];
        let merged = merge_native_words_using_plain_text(words, "1 Weltmeisterschaft");

        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].text, "1");
        assert_eq!(merged[1].text, "Weltmeisterschaft");
    }

    #[test]
    fn native_text_layer_keeps_normal_words_when_plain_text_lacks_spaces() {
        let words = vec![
            test_word("mindestens", 10.0, 20.0, 70.0, 10.0),
            test_word("zwei", 84.0, 20.0, 24.0, 10.0),
            test_word("stunden", 112.0, 20.0, 42.0, 10.0),
        ];
        let merged = merge_native_words_using_plain_text(words, "mindestenszweistunden");

        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].text, "mindestens");
        assert_eq!(merged[1].text, "zwei");
        assert_eq!(merged[2].text, "stunden");
    }

    #[test]
    fn native_text_layer_splits_joined_words_using_plain_text() {
        let words = vec![test_word(
            "Konstrukteursweltmeisterschaftwerden",
            10.0,
            20.0,
            160.0,
            10.0,
        )];
        let split = split_native_words_using_plain_text(
            words,
            "Fahrer- und Konstrukteursweltmeisterschaft werden parallel ermittelt",
        );
        let texts = split
            .iter()
            .map(|word| word.text.as_str())
            .collect::<Vec<_>>();

        assert_eq!(texts, vec!["Konstrukteursweltmeisterschaft", "werden"]);
        assert!(split[0].width < 160.0);
        assert!(split[1].x > split[0].x);
    }

    #[test]
    fn native_text_layer_keeps_hyphenated_compound_from_plain_text() {
        let words = vec![test_word(
            "Automobil-Weltmeisterschaft",
            10.0,
            20.0,
            120.0,
            10.0,
        )];
        let split = split_native_words_using_plain_text(
            words,
            "Die Formel-1-Weltmeisterschaft (bis 1980 Automobil-Weltmeisterschaft) wird",
        );

        assert_eq!(split.len(), 1);
        assert_eq!(split[0].text, "Automobil-Weltmeisterschaft");
    }

    #[test]
    fn native_text_layer_recovers_alignment_after_wide_chart_token() {
        let words = vec![
            test_word("0123456789012345", 10.0, 20.0, 160.0, 10.0),
            test_word("DieReifengehören", 10.0, 40.0, 120.0, 10.0),
        ];
        let split = split_native_words_using_plain_text(
            words,
            "0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 Die Reifen gehören",
        );
        let texts = split
            .iter()
            .map(|word| word.text.as_str())
            .collect::<Vec<_>>();

        assert_eq!(&texts[texts.len() - 3..], &["Die", "Reifen", "gehören"]);
    }

    #[test]
    fn native_text_layer_keeps_real_spaces_and_line_breaks() {
        let previous = PixelBounds {
            left: 10.0,
            top: 20.0,
            right: 40.0,
            bottom: 30.0,
        };
        let same_line_next = PixelBounds {
            left: 42.0,
            top: 20.0,
            right: 78.0,
            bottom: 30.0,
        };
        let next_line = PixelBounds {
            left: 10.0,
            top: 34.0,
            right: 44.0,
            bottom: 44.0,
        };

        assert!(native_space_is_word_break(
            "FIA",
            previous,
            'F',
            same_line_next,
            false
        ));
        assert!(native_space_is_word_break(
            "Welt", previous, 'm', next_line, true
        ));
    }

    #[test]
    fn native_text_layer_splits_missing_space_on_large_visual_gap() {
        let previous = PixelBounds {
            left: 10.0,
            top: 20.0,
            right: 40.0,
            bottom: 30.0,
        };
        let next = PixelBounds {
            left: 48.0,
            top: 20.0,
            right: 84.0,
            bottom: 30.0,
        };

        assert!(native_gap_without_space_is_word_break(
            "FIA", previous, 'F', next
        ));
    }

    #[test]
    fn native_text_layer_splits_missing_space_on_normal_visual_gap() {
        let previous = PixelBounds {
            left: 10.0,
            top: 20.0,
            right: 80.0,
            bottom: 30.0,
        };
        let next = PixelBounds {
            left: 84.0,
            top: 20.0,
            right: 108.0,
            bottom: 30.0,
        };

        assert!(native_gap_without_space_is_word_break(
            "mindestens",
            previous,
            'z',
            next
        ));
    }

    fn test_word(text: &str, x: f32, y: f32, width: f32, height: f32) -> OcrWord {
        OcrWord {
            text: text.to_string(),
            x,
            y,
            width,
            height,
            confidence: 1.0,
        }
    }

    #[test]
    fn recognizer_and_dictionary_are_chosen_as_a_pair_for_the_language() {
        let dir = tempfile::tempdir().unwrap();
        let touch = |name: &str| std::fs::write(dir.path().join(name), b"").unwrap();
        let chosen = |lang: &str| {
            let (rec, dict) = recognizer_files(dir.path(), lang).unwrap();
            (
                rec.file_name().unwrap().to_string_lossy().to_string(),
                dict.map(|dict| dict.file_name().unwrap().to_string_lossy().to_string()),
            )
        };
        touch("ch_PP-OCRv5_rec_mobile_infer.onnx");
        touch("ppocrv5_dict.txt");
        assert_eq!(
            chosen("de"),
            (
                "ch_PP-OCRv5_rec_mobile_infer.onnx".into(),
                Some("ppocrv5_dict.txt".into())
            )
        );

        // A family recognizer comes first, with its own dictionary or
        // none (then it must carry one), never the bundled one.
        touch("latin_PP-OCRv5_mobile_rec_infer.onnx");
        assert_eq!(
            chosen("de"),
            ("latin_PP-OCRv5_mobile_rec_infer.onnx".into(), None)
        );
        touch("latin_dict.txt");
        assert_eq!(
            chosen("de"),
            (
                "latin_PP-OCRv5_mobile_rec_infer.onnx".into(),
                Some("latin_dict.txt".into())
            )
        );
        assert_eq!(chosen("pl_PL").0, "latin_PP-OCRv5_mobile_rec_infer.onnx");
        assert_eq!(chosen("zh").0, "ch_PP-OCRv5_rec_mobile_infer.onnx");
        let candidates = recognizer_candidates(dir.path(), "de");
        assert!(candidates.last().unwrap().bundled);
        assert!(!candidates[0].bundled);

        // The README's drop-in recognizer wins over families, with dict.txt only.
        touch("rec.onnx");
        assert_eq!(chosen("de"), ("rec.onnx".into(), None));
        touch("dict.txt");
        assert_eq!(chosen("ru"), ("rec.onnx".into(), Some("dict.txt".into())));

        // A language's own pair wins over everything.
        touch("de_rec.onnx");
        touch("de_dict.txt");
        assert_eq!(
            chosen("de"),
            ("de_rec.onnx".into(), Some("de_dict.txt".into()))
        );
    }

    #[test]
    fn dictionary_files_get_the_blank_and_space_the_model_expects() {
        // PaddleOCR's own format: characters only.
        let paddle = "a\r\nb\r\nc\n";
        assert_eq!(
            dictionary_keys(paddle, Some(5)).unwrap(),
            ["#", "a", "b", "c", " "]
        );
        assert_eq!(
            dictionary_keys(paddle, Some(4)).unwrap(),
            ["#", "a", "b", "c"]
        );
        // Already laid out for paddle-ocr-rs.
        assert_eq!(
            dictionary_keys("#\na\nb\n ", Some(4)).unwrap(),
            ["#", "a", "b", " "]
        );
        // Unknown class count: as it is.
        assert_eq!(dictionary_keys("a\nb", None).unwrap(), ["a", "b"]);
        // Another model's dictionary.
        assert!(dictionary_keys(paddle, Some(90)).is_err());
    }
}

struct OcrEngine {
    ocr: OAROCR,
    layout: Option<LayoutDetectionPredictor>,
}

const DETECTION_MODELS: &[&str] = &[
    "det.onnx",
    "pp-ocrv6_medium_det.onnx",
    "pp-ocrv6_small_det.onnx",
    "pp-ocrv6_tiny_det.onnx",
    "ch_PP-OCRv5_mobile_det.onnx",
    "ch_PP-OCRv4_det_infer.onnx",
    "ch_PP-OCRv4_det_server_infer.onnx",
    "ch_PP-OCRv3_det_infer.onnx",
];

const DETECTION_MODELS_SMALL: &[&str] = &[
    "det.onnx",
    "pp-ocrv6_small_det.onnx",
    "pp-ocrv6_medium_det.onnx",
    "pp-ocrv6_tiny_det.onnx",
    "ch_PP-OCRv5_mobile_det.onnx",
    "ch_PP-OCRv4_det_infer.onnx",
    "ch_PP-OCRv4_det_server_infer.onnx",
    "ch_PP-OCRv3_det_infer.onnx",
];

const ORIENTATION_MODELS: &[&str] = &[
    "p2o_pp-lcnet_x0_25_textline_ori.onnx",
    "PP-LCNet_x0_25_textline_ori.onnx",
    "cls.onnx",
    "ch_ppocr_mobile_v2.0_cls_infer.onnx",
    "ch_ppocr_mobile_v2.0_cls.onnx",
];

fn build_ort_session_config(device: DeviceMode, threads: usize) -> Result<OrtSessionConfig> {
    let base = OrtSessionConfig::new()
        .with_intra_threads(threads)
        .with_log_severity_level(3);

    let cpu_only = || base.clone().with_execution_providers(vec![OrtExecutionProvider::CPU]);

    match device {
        DeviceMode::Cpu => Ok(cpu_only()),
        DeviceMode::Auto => {
            #[cfg(windows)]
            {
                let dml = OrtExecutionProvider::DirectML { device_id: Some(0) };
                if verify_execution_provider(&dml).is_ok() {
                    return Ok(base
                        .with_execution_providers(vec![dml, OrtExecutionProvider::CPU])
                        .with_parallel_execution(false)
                        .with_memory_pattern(false));
                }
                Ok(cpu_only())
            }
            #[cfg(target_os = "linux")]
            {
                if verify_execution_provider(&OrtExecutionProvider::WebGPU).is_ok() {
                    return Ok(base.with_execution_providers(vec![
                        OrtExecutionProvider::WebGPU,
                        OrtExecutionProvider::CPU,
                    ]));
                }
                Ok(cpu_only())
            }
            #[cfg(target_os = "macos")]
            {
                let coreml = OrtExecutionProvider::CoreML {
                    ane_only: None,
                    subgraphs: None,
                };
                if verify_execution_provider(&coreml).is_ok() {
                    return Ok(base.with_execution_providers(vec![
                        coreml,
                        OrtExecutionProvider::CPU,
                    ]));
                }
                Ok(cpu_only())
            }
            #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
            {
                Ok(cpu_only())
            }
        }
        DeviceMode::DirectMl => {
            #[cfg(windows)]
            {
                let dml = OrtExecutionProvider::DirectML { device_id: Some(0) };
                verify_execution_provider(&dml)
                    .map_err(|err| anyhow::anyhow!("DirectML EP is unavailable: {err}"))?;
                Ok(base
                    .with_execution_providers(vec![dml, OrtExecutionProvider::CPU])
                    .with_parallel_execution(false)
                    .with_memory_pattern(false))
            }
            #[cfg(not(windows))]
            {
                bail!("DirectML is not available on this platform")
            }
        }
        DeviceMode::WebGpu => {
            #[cfg(target_os = "linux")]
            {
                verify_execution_provider(&OrtExecutionProvider::WebGPU)
                    .map_err(|err| anyhow::anyhow!("WebGPU EP is unavailable: {err}"))?;
                Ok(base.with_execution_providers(vec![
                    OrtExecutionProvider::WebGPU,
                    OrtExecutionProvider::CPU,
                ]))
            }
            #[cfg(not(target_os = "linux"))]
            {
                bail!("WebGPU is not available on this platform")
            }
        }
        DeviceMode::CoreMl => {
            #[cfg(target_os = "macos")]
            {
                let coreml = OrtExecutionProvider::CoreML {
                    ane_only: None,
                    subgraphs: None,
                };
                verify_execution_provider(&coreml)
                    .map_err(|err| anyhow::anyhow!("CoreML EP is unavailable: {err}"))?;
                Ok(base.with_execution_providers(vec![coreml, OrtExecutionProvider::CPU]))
            }
            #[cfg(not(target_os = "macos"))]
            {
                bail!("CoreML is not available on this platform")
            }
        }
    }
}

fn write_gpu_status(args: &Args) -> Result<()> {
    #[cfg(windows)]
    let (device, provider) = (DeviceMode::DirectMl, "directml");
    #[cfg(target_os = "linux")]
    let (device, provider) = (DeviceMode::WebGpu, "webgpu");
    #[cfg(target_os = "macos")]
    let (device, provider) = (DeviceMode::CoreMl, "coreml");
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    return print_gpu_status("unavailable", "cpu");

    let models_dir = args
        .models_dir
        .clone()
        .unwrap_or(runtime_root()?.join("models"));
    let ready = load_ocr(&models_dir, args, device).is_ok();
    print_gpu_status(
        if ready { "ready" } else { "unavailable" },
        if ready { provider } else { "cpu" },
    )?;
    Ok(())
}

fn print_gpu_status(status: &'static str, provider: &'static str) -> Result<()> {
    println!(
        "{}",
        serde_json::to_string(&GpuStatus { status, provider })
            .context("failed to serialize GPU status")?
    );
    Ok(())
}

fn next_value(args: &mut impl Iterator<Item = String>, name: &str) -> Result<String> {
    args.next()
        .with_context(|| format!("missing value for {name}"))
}

fn next_path(args: &mut impl Iterator<Item = String>, name: &str) -> Result<PathBuf> {
    Ok(PathBuf::from(next_value(args, name)?))
}

fn parse_next<T>(args: &mut impl Iterator<Item = String>, name: &str) -> Result<T>
where
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    let value = next_value(args, name)?;
    value
        .parse::<T>()
        .map_err(|err| anyhow::anyhow!("invalid value for {name}: {value} ({err})"))
}

fn runtime_root() -> Result<PathBuf> {
    let exe = env::current_exe().context("failed to locate current executable")?;
    let exe_dir = exe
        .parent()
        .context("failed to locate executable directory")?;
    if exe_dir.file_name().and_then(|name| name.to_str()) == Some("bin") {
        Ok(exe_dir
            .parent()
            .context("failed to locate OCR runtime directory")?
            .to_path_buf())
    } else {
        Ok(exe_dir.to_path_buf())
    }
}

fn model_search_dirs<'a>(models_dir: &'a Path, extra_models_dir: Option<&'a Path>) -> Vec<&'a Path> {
    let mut dirs = Vec::with_capacity(2);
    if let Some(extra) = extra_models_dir {
        if extra != models_dir {
            dirs.push(extra);
        }
    }
    dirs.push(models_dir);
    dirs
}

fn format_dirs(dirs: &[&Path]) -> String {
    dirs.iter()
        .map(|d| d.display().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

fn load_ocr(models_dir: &Path, args: &Args, device: DeviceMode) -> Result<OcrEngine> {
    let ort_config = build_ort_session_config(device, args.threads)?;
    let dirs = model_search_dirs(models_dir, args.extra_models_dir.as_deref());
    let det_candidates = match args.model_tier {
        ModelTier::Small => DETECTION_MODELS_SMALL,
        ModelTier::Auto | ModelTier::Medium => DETECTION_MODELS,
    };
    let det = find_existing_in_dirs(&dirs, det_candidates, "detection model")?;
    let ori = if args.angle {
        find_optional_in_dirs(&dirs, ORIENTATION_MODELS)
    } else {
        None
    };
    let det_config = TextDetectionConfig {
        score_threshold: 0.3,
        box_threshold: 0.6,
        unclip_ratio: 1.5,
        max_candidates: 3000,
        limit_side_len: Some(args.ocr_max_side as u32),
        limit_type: Some(LimitType::Max),
        max_side_len: Some(4000),
    };

    let mut last_error: Option<anyhow::Error> = None;
    for recognizer in recognizer_candidates_in_dirs(&dirs, &args.lang, args.model_tier) {
        let Some(dict_path) = &recognizer.dict else {
            eprintln!(
                "wordhunter-paddleocr: skipping {} (no matching dictionary file found)",
                recognizer.rec.display()
            );
            continue;
        };
        let dict_content = match load_character_dict_content(dict_path) {
            Ok(content) => content,
            Err(error) => {
                eprintln!(
                    "wordhunter-paddleocr: skipping {} ({error:#})",
                    recognizer.rec.display()
                );
                last_error = Some(error);
                continue;
            }
        };

        let base = lang_base(&args.lang);
        if recognizer.bundled
            && (is_cyrillic_lang(&base)
                || matches!(base.as_str(), "el" | "grc")
                || non_v6_script_family(&base).is_some())
        {
            eprintln!(
                "wordhunter-paddleocr: no script recognizer for \"{}\" in {}; falling back to {}",
                args.lang,
                format_dirs(&dirs),
                recognizer.rec.display()
            );
        }

        let mut builder = OAROCRBuilder::new(&det, &recognizer.rec, dict_path)
            .character_dict_content(dict_content)
            .ort_session(ort_config.clone())
            .return_word_box(true)
            .reading_order(ReadingOrder::TextColumns)
            .split_column_gutters(true)
            .text_detection_config(det_config.clone());

        if let Some(ori_path) = &ori {
            builder = builder.with_text_line_orientation_classification(ori_path);
        }

        match builder.build() {
            Ok(ocr) => {
                let layout = if args.no_layout || args.gpu_status {
                    None
                } else {
                    load_optional_layout_detector(&dirs, &ort_config)
                };
                return Ok(OcrEngine { ocr, layout });
            }
            Err(error) => {
                eprintln!(
                    "wordhunter-paddleocr: failed to load {}: {error}",
                    recognizer.rec.display()
                );
                last_error = Some(anyhow::anyhow!(error));
            }
        }
    }

    match last_error {
        Some(err) => Err(err).context(format!(
            "missing a usable PaddleOCR recognition model in {}",
            format_dirs(&dirs)
        )),
        None => bail!(
            "missing a usable PaddleOCR recognition model in {}",
            format_dirs(&dirs)
        ),
    }
}

fn load_optional_layout_detector(
    dirs: &[&Path],
    ort_config: &OrtSessionConfig,
) -> Option<LayoutDetectionPredictor> {
    type LayoutCandidate = (&'static str, &'static str, fn() -> LayoutDetectionConfig);
    let candidates: &[LayoutCandidate] = &[
        (
            "pp-doclayoutv4.onnx",
            "pp_doclayoutv4",
            LayoutDetectionConfig::with_pp_doclayoutv4_defaults,
        ),
        (
            "pp-doclayout-m.onnx",
            "pp_doclayout_m",
            LayoutDetectionConfig::with_pp_structurev3_defaults,
        ),
        (
            "pp-doclayout-s.onnx",
            "pp_doclayout_s",
            LayoutDetectionConfig::with_pp_structurev3_defaults,
        ),
    ];
    for &(filename, model_name, config_fn) in candidates {
        for dir in dirs {
            let path = dir.join(filename);
            if !path.is_file() {
                continue;
            }
            match LayoutDetectionPredictor::builder()
                .model_name(model_name)
                .with_config(config_fn())
                .with_ort_config(ort_config.clone())
                .build(&path)
            {
                Ok(predictor) => return Some(predictor),
                Err(error) => {
                    eprintln!(
                        "wordhunter-paddleocr: ignoring optional layout model {}: {error}",
                        path.display()
                    );
                }
            }
        }
    }
    None
}

fn lang_base(lang: &str) -> String {
    lang.split(['-', '_'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn is_cyrillic_lang(base: &str) -> bool {
    matches!(
        base,
        "ru" | "uk" | "be" | "bg" | "mk" | "sr" | "kk" | "ky" | "mn" | "tg" | "uz"
    )
}

fn is_latin_lang(base: &str) -> bool {
    matches!(
        base,
        "de" | "pl"
            | "fr"
            | "es"
            | "it"
            | "pt"
            | "nl"
            | "cs"
            | "sk"
            | "sl"
            | "hr"
            | "bs"
            | "hu"
            | "ro"
            | "sv"
            | "da"
            | "no"
            | "nb"
            | "nn"
            | "fi"
            | "et"
            | "lv"
            | "lt"
            | "tr"
            | "az"
            | "sq"
            | "ga"
            | "cy"
            | "is"
            | "mt"
            | "la"
            | "id"
            | "ms"
            | "ca"
            | "eu"
            | "gl"
            | "af"
            | "sw"
            | "tl"
    )
}

fn non_v6_script_family(base: &str) -> Option<&'static str> {
    Some(match base {
        "ar" | "fa" | "ur" | "ug" => "arabic",
        "hi" | "mr" | "ne" | "sa" => "devanagari",
        "ko" => "korean",
        "th" => "th",
        _ => return None,
    })
}

struct Recognizer {
    rec: PathBuf,
    /// Its own dictionary (`.txt` or PaddleX `.yml`); never another model's.
    dict: Option<PathBuf>,
    bundled: bool,
}

/// Recognizers for the language, best first:
/// 1. Language-specific `{lang}_rec.onnx` (+ `{lang}_dict.txt` / `.yml`)
/// 2. Drop-in `rec.onnx` (+ `dict.txt` / `.yml`)
/// 3. Cyrillic (`ru`, `uk`, `be`, `bg`, `mk`, `sr`, `kk`, `ky`, `mn`, `tg`, `uz`) ->
///    `cyrillic_pp-ocrv6_{medium,small,tiny}_rec.onnx` -> fallback `eslav`/`cyrillic` v5
/// 4. Greek (`el`, `grc`) -> `el_PP-OCRv5_*` + `el_dict.txt`
/// 5. Non-v6 scripts (`arabic`, `devanagari`, `korean`, `th`) -> `{family}_PP-OCRv5_*`
/// 6. Universal PP-OCRv6 (`pp-ocrv6_{medium,small,tiny}_rec.onnx` + `ppocrv6_dict.txt`/`.yml`)
/// 7. Legacy Latin v5 (`latin_PP-OCRv5_*`) -> Legacy Chinese/English v5/v4/v3 fallback.
#[cfg_attr(not(test), allow(dead_code))]
fn recognizer_candidates(models_dir: &Path, lang: &str) -> Vec<Recognizer> {
    recognizer_candidates_in_dirs(&[models_dir], lang, ModelTier::Auto)
}

fn recognizer_candidates_in_dirs(dirs: &[&Path], lang: &str, tier: ModelTier) -> Vec<Recognizer> {
    let base = lang_base(lang);
    let mut candidates = Vec::new();
    let mut push_if_exists = |rec_name: &str, dict_names: &[&str], bundled: bool| {
        for dir in dirs {
            let rec = dir.join(rec_name);
            if rec.is_file() {
                candidates.push(Recognizer {
                    rec,
                    dict: find_optional_preferring_dir(Some(dir), dirs, dict_names),
                    bundled,
                });
            }
        }
    };

    // 1. Language-specific drop-in
    if !base.is_empty() && base != "auto" {
        let rec_name = format!("{base}_rec.onnx");
        let d_txt = format!("{base}_dict.txt");
        let d_yml = format!("{base}_rec.yml");
        let d_base_yml = format!("{base}.yml");
        push_if_exists(
            &rec_name,
            &[d_txt.as_str(), d_yml.as_str(), d_base_yml.as_str()],
            false,
        );
    }

    // 2. Generic drop-in
    push_if_exists(
        "rec.onnx",
        &["dict.txt", "rec.yml", "inference.yml"],
        false,
    );

    // 3. Cyrillic (v6 preferred, then v5 eslav/cyrillic fallback)
    if is_cyrillic_lang(&base) {
        let cyrillic_v6: &[(&str, &[&str])] = match tier {
            ModelTier::Small => &[
                (
                    "cyrillic_pp-ocrv6_small_rec.onnx",
                    &[
                        "cyrillic_pp-ocrv6_small_rec.yml",
                        "cyrillic_pp-ocrv6_small_dict.txt",
                        "cyrillic_dict.txt",
                    ],
                ),
                (
                    "cyrillic_pp-ocrv6_medium_rec.onnx",
                    &[
                        "cyrillic_pp-ocrv6_medium_rec.yml",
                        "cyrillic_pp-ocrv6_medium_dict.txt",
                        "cyrillic_dict.txt",
                    ],
                ),
                (
                    "cyrillic_pp-ocrv6_tiny_rec.onnx",
                    &[
                        "cyrillic_pp-ocrv6_tiny_rec.yml",
                        "cyrillic_pp-ocrv6_tiny_dict.txt",
                        "cyrillic_dict.txt",
                    ],
                ),
            ],
            ModelTier::Auto | ModelTier::Medium => &[
                (
                    "cyrillic_pp-ocrv6_medium_rec.onnx",
                    &[
                        "cyrillic_pp-ocrv6_medium_rec.yml",
                        "cyrillic_pp-ocrv6_medium_dict.txt",
                        "cyrillic_dict.txt",
                    ],
                ),
                (
                    "cyrillic_pp-ocrv6_small_rec.onnx",
                    &[
                        "cyrillic_pp-ocrv6_small_rec.yml",
                        "cyrillic_pp-ocrv6_small_dict.txt",
                        "cyrillic_dict.txt",
                    ],
                ),
                (
                    "cyrillic_pp-ocrv6_tiny_rec.onnx",
                    &[
                        "cyrillic_pp-ocrv6_tiny_rec.yml",
                        "cyrillic_pp-ocrv6_tiny_dict.txt",
                        "cyrillic_dict.txt",
                    ],
                ),
            ],
        };
        for &(rec, dicts) in cyrillic_v6 {
            push_if_exists(rec, dicts, false);
        }
        if matches!(base.as_str(), "ru" | "uk" | "be") {
            for rec in [
                "eslav_PP-OCRv5_mobile_rec_infer.onnx",
                "eslav_PP-OCRv5_rec_mobile_infer.onnx",
                "eslav_rec.onnx",
            ] {
                push_if_exists(rec, &["eslav_dict.txt"], false);
            }
        }
        for rec in [
            "cyrillic_PP-OCRv5_mobile_rec_infer.onnx",
            "cyrillic_PP-OCRv5_rec_mobile_infer.onnx",
            "cyrillic_rec.onnx",
        ] {
            push_if_exists(rec, &["cyrillic_dict.txt"], false);
        }
    }

    // 4. Greek (v5)
    if matches!(base.as_str(), "el" | "grc") {
        for rec in [
            "el_PP-OCRv5_mobile_rec_infer.onnx",
            "el_PP-OCRv5_rec_mobile_infer.onnx",
            "el_rec.onnx",
        ] {
            push_if_exists(rec, &["el_dict.txt"], false);
        }
    }

    // 5. Non-v6 scripts (Arabic, Devanagari, Korean, Thai)
    if let Some(family) = non_v6_script_family(&base) {
        let dict_name = format!("{family}_dict.txt");
        for rec in [
            format!("{family}_PP-OCRv5_mobile_rec_infer.onnx"),
            format!("{family}_PP-OCRv5_rec_mobile_infer.onnx"),
            format!("{family}_rec.onnx"),
        ] {
            push_if_exists(&rec, &[dict_name.as_str()], false);
        }
    }

    // 6. Universal PP-OCRv6 (covers EN, ZH, JA, PL, DE, FR, ES, IT, PT, CS, TR, etc.)
    let universal_v6: &[(&str, &[&str])] = match tier {
        ModelTier::Small => &[
            (
                "pp-ocrv6_small_rec.onnx",
                &["pp-ocrv6_small_rec.yml", "ppocrv6_dict.txt", "inference.yml"],
            ),
            (
                "pp-ocrv6_medium_rec.onnx",
                &["pp-ocrv6_medium_rec.yml", "ppocrv6_dict.txt", "inference.yml"],
            ),
            (
                "pp-ocrv6_tiny_rec.onnx",
                &["pp-ocrv6_tiny_rec.yml", "ppocrv6_tiny_dict.txt"],
            ),
        ],
        ModelTier::Auto | ModelTier::Medium => &[
            (
                "pp-ocrv6_medium_rec.onnx",
                &["pp-ocrv6_medium_rec.yml", "ppocrv6_dict.txt", "inference.yml"],
            ),
            (
                "pp-ocrv6_small_rec.onnx",
                &["pp-ocrv6_small_rec.yml", "ppocrv6_dict.txt", "inference.yml"],
            ),
            (
                "pp-ocrv6_tiny_rec.onnx",
                &["pp-ocrv6_tiny_rec.yml", "ppocrv6_tiny_dict.txt"],
            ),
        ],
    };
    for &(rec, dicts) in universal_v6 {
        push_if_exists(rec, dicts, true);
    }

    // 7. Legacy Latin v5 fallback (used when only v5 models are installed)
    if is_latin_lang(&base) {
        for rec in [
            "latin_PP-OCRv5_mobile_rec_infer.onnx",
            "latin_PP-OCRv5_rec_mobile_infer.onnx",
            "latin_rec.onnx",
        ] {
            push_if_exists(rec, &["latin_dict.txt"], false);
        }
    }

    // 8. Legacy bundled Chinese/English v5/v4/v3 fallback
    if let Some(rec) = find_optional_in_dirs(
        dirs,
        &[
            "ch_PP-OCRv5_rec_mobile_infer.onnx",
            "ch_PP-OCRv5_mobile_rec.onnx",
            "ch_PP-OCRv4_rec_infer.onnx",
            "ch_PP-OCRv3_rec_infer.onnx",
        ],
    ) {
        let dict = find_optional_preferring_dir(
            rec.parent(),
            dirs,
            &[
                "ppocrv5_dict.txt",
                "ch_PP-OCRv5_rec_mobile_infer.txt",
                "ppocr_keys_v1.txt",
            ],
        );
        candidates.push(Recognizer {
            rec,
            dict,
            bundled: true,
        });
    }

    candidates
}

#[cfg(test)]
fn recognizer_files(models_dir: &Path, lang: &str) -> Option<(PathBuf, Option<PathBuf>)> {
    recognizer_candidates(models_dir, lang)
        .into_iter()
        .next()
        .map(|recognizer| (recognizer.rec, recognizer.dict))
}

fn load_character_dict_content(path: &Path) -> Result<String> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read dictionary {}", path.display()))?;
    let is_yaml = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("yml") || ext.eq_ignore_ascii_case("yaml"));
    if is_yaml {
        let chars = parse_yaml_character_dict(&raw)
            .with_context(|| format!("failed to parse YAML character_dict in {}", path.display()))?;
        return Ok(chars.join("\n"));
    }
    let mut lines: Vec<&str> = raw
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    if lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    if lines.is_empty() {
        bail!("dictionary file {} is empty", path.display());
    }
    Ok(lines.join("\n"))
}

/// Minimal parser for PaddleX `inference.yml` `PostProcess.character_dict:` lists.
/// Preserves Unicode spaces (e.g. U+3000) by only trimming ASCII indentation.
fn parse_yaml_character_dict(content: &str) -> Result<Vec<String>> {
    let mut items = Vec::new();
    let mut dict_indent: Option<usize> = None;
    for raw in content.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let indent = line
            .bytes()
            .take_while(|&b| b == b' ' || b == b'\t')
            .count();
        let rest = &line[indent..];
        let Some(base_indent) = dict_indent else {
            if rest.trim_end() == "character_dict:" {
                dict_indent = Some(indent);
            }
            continue;
        };
        if rest.is_empty() || rest.starts_with('#') {
            continue;
        }
        if let Some(val) = rest.strip_prefix("- ") {
            let unquoted = if val.len() >= 2 && val.starts_with('\'') && val.ends_with('\'') {
                val[1..val.len() - 1].replace("''", "'")
            } else if val.len() >= 2 && val.starts_with('"') && val.ends_with('"') {
                parse_yaml_double_quoted(&val[1..val.len() - 1])
            } else {
                val.to_string()
            };
            items.push(unquoted);
        } else if indent <= base_indent {
            break;
        }
    }
    if items.is_empty() {
        bail!("YAML dictionary contains no character_dict entries");
    }
    Ok(items)
}

fn parse_yaml_double_quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('0') => out.push('\0'),
            Some('x') => {
                let hex: String = chars.by_ref().take(2).collect();
                if let Ok(code) = u32::from_str_radix(&hex, 16) {
                    if let Some(c) = char::from_u32(code) {
                        out.push(c);
                    }
                }
            }
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                if let Ok(code) = u32::from_str_radix(&hex, 16) {
                    if let Some(c) = char::from_u32(code) {
                        out.push(c);
                    }
                }
            }
            Some('U') => {
                let hex: String = chars.by_ref().take(8).collect();
                if hex.len() == 8 {
                    if let Ok(code) = u32::from_str_radix(&hex, 16) {
                        if let Some(c) = char::from_u32(code) {
                            out.push(c);
                        }
                    }
                }
            }
            Some(other) => out.push(other),
            None => break,
        }
    }
    out
}

/// A dictionary's lines as the recognizer's classes, for a model with
/// `classes` outputs per step. Kept for compatibility with existing tests.
#[cfg_attr(not(test), allow(dead_code))]
fn dictionary_keys(content: &str, classes: Option<usize>) -> Result<Vec<String>> {
    let mut lines = content
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line).to_string())
        .collect::<Vec<_>>();
    if lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let Some(classes) = classes else {
        return Ok(lines);
    };
    let blank = || "#".to_string();
    match classes.checked_sub(lines.len()) {
        Some(0) => Ok(lines),
        Some(1) => Ok(std::iter::once(blank()).chain(lines).collect()),
        Some(2) => Ok(std::iter::once(blank())
            .chain(lines)
            .chain(std::iter::once(" ".to_string()))
            .collect()),
        _ => bail!(
            "it lists {} characters for a model with {classes} classes",
            lines.len()
        ),
    }
}

fn ensure_ocr<'a>(
    ocr: &'a mut Option<OcrEngine>,
    models_dir: &Path,
    args: &Args,
) -> Result<&'a OcrEngine> {
    if ocr.is_none() {
        *ocr = Some(load_ocr(models_dir, args, args.device)?);
    }
    Ok(ocr.as_ref().expect("OCR was initialized"))
}

fn find_existing_in_dirs(dirs: &[&Path], names: &[&str], description: &str) -> Result<PathBuf> {
    find_optional_in_dirs(dirs, names).with_context(|| {
        let expected = names.join(", ");
        format!(
            "missing PaddleOCR {description} in {} (expected one of: {expected})",
            format_dirs(dirs)
        )
    })
}

fn find_optional_in_dirs(dirs: &[&Path], names: &[&str]) -> Option<PathBuf> {
    for name in names {
        for dir in dirs {
            let path = dir.join(name);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

fn find_optional_preferring_dir(
    preferred: Option<&Path>,
    dirs: &[&Path],
    names: &[&str],
) -> Option<PathBuf> {
    for name in names {
        if let Some(pref) = preferred {
            let path = pref.join(name);
            if path.is_file() {
                return Some(path);
            }
        }
        for dir in dirs {
            if preferred == Some(*dir) {
                continue;
            }
            let path = dir.join(name);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

fn load_pdfium() -> Result<Pdfium> {
    let exe = env::current_exe().context("failed to locate current executable")?;
    let exe_dir = exe
        .parent()
        .context("failed to locate executable directory")?;
    let local_library = Pdfium::pdfium_platform_library_name_at_path(exe_dir);
    let bindings = Pdfium::bind_to_library(local_library).or_else(|local_err| {
        Pdfium::bind_to_system_library()
            .with_context(|| format!("failed to load bundled pdfium.dll ({local_err})"))
    })?;
    Ok(Pdfium::new(bindings))
}

fn to_rgb_image(image: DynamicImage) -> RgbImage {
    let rgba = image.to_rgba8();
    RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let pixel = rgba.get_pixel(x, y).0;
        let alpha = u16::from(pixel[3]);
        let blend =
            |channel: u8| ((u16::from(channel) * alpha + 255 * (255 - alpha) + 127) / 255) as u8;
        Rgb([blend(pixel[0]), blend(pixel[1]), blend(pixel[2])])
    })
}

type ExtractedTextLayer = (Vec<OcrLine>, Vec<OcrWord>, String);

fn extract_pdf_text_layer(
    page: &PdfPage<'_>,
    image_width: u32,
    image_height: u32,
) -> Result<Option<ExtractedTextLayer>> {
    let page_text = match page.text() {
        Ok(text) => text,
        Err(_) => return Ok(None),
    };
    let page_width = page.width().value.max(1.0);
    let page_height = page.height().value.max(1.0);

    let mut words = Vec::new();
    let mut current = String::new();
    let mut current_bounds = None;
    let mut last_char_bounds = None;
    let mut pending_space = None;

    for text_char in page_text.chars().iter() {
        let Some(ch) = text_char.unicode_char() else {
            continue;
        };
        if ch == '\0' || (ch.is_control() && !ch.is_whitespace()) {
            continue;
        }
        let char_bounds = text_char
            .loose_bounds()
            .or_else(|_| text_char.tight_bounds())
            .ok()
            .and_then(|bounds| {
                pdf_rect_to_pixels(bounds, page_width, page_height, image_width, image_height)
            });

        if ch.is_whitespace() {
            if !current.is_empty() {
                pending_space = Some(PendingNativeSpace {
                    hard_break: pending_space
                        .map(|space: PendingNativeSpace| space.hard_break)
                        .unwrap_or(false)
                        || native_whitespace_is_hard_break(ch),
                });
            }
            continue;
        }

        let Some(char_bounds) = char_bounds else {
            continue;
        };

        if let Some(previous_bounds) = last_char_bounds {
            let should_break = pending_space
                .map(|space| {
                    native_space_is_word_break(
                        &current,
                        previous_bounds,
                        ch,
                        char_bounds,
                        space.hard_break,
                    )
                })
                .unwrap_or_else(|| {
                    native_gap_without_space_is_word_break(
                        &current,
                        previous_bounds,
                        ch,
                        char_bounds,
                    )
                });
            if should_break {
                flush_native_word(
                    &mut words,
                    &mut current,
                    &mut current_bounds,
                    image_width,
                    image_height,
                );
            }
        }
        pending_space = None;

        current_bounds = Some(match current_bounds {
            Some(bounds) => bounds.union(char_bounds),
            None => char_bounds,
        });
        current.push(ch);
        last_char_bounds = Some(char_bounds);
    }

    flush_native_word(
        &mut words,
        &mut current,
        &mut current_bounds,
        image_width,
        image_height,
    );
    let plain_text = page_text.all();
    let words = split_native_words_using_plain_text(
        merge_native_words_using_plain_text(words, &plain_text),
        &plain_text,
    );

    if !native_text_layer_is_useful(&words)
        || native_text_layer_looks_corrupted(&plain_text, &words, image_width)
    {
        return Ok(None);
    }

    let text =
        clean_native_plain_page_text(&plain_text).unwrap_or_else(|| native_text_from_words(&words));
    let lines = words.iter().map(native_word_to_line).collect();
    Ok(Some((lines, words, text)))
}

#[derive(Clone, Copy, Debug)]
struct PendingNativeSpace {
    hard_break: bool,
}

#[derive(Clone, Copy, Debug)]
struct PixelBounds {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl PixelBounds {
    fn union(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }

    fn width(self) -> f32 {
        (self.right - self.left).max(1.0)
    }

    fn height(self) -> f32 {
        (self.bottom - self.top).max(1.0)
    }
}

fn native_whitespace_is_hard_break(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{000C}' | '\u{2028}' | '\u{2029}')
}

fn native_space_is_word_break(
    current: &str,
    previous: PixelBounds,
    next_char: char,
    next: PixelBounds,
    hard_break: bool,
) -> bool {
    if hard_break || native_bounds_are_on_different_lines(previous, next) {
        return true;
    }

    let gap = native_horizontal_gap(previous, next);
    !(gap <= native_false_space_gap(previous, next)
        && native_chars_can_merge_across_pdf_space(current, next_char))
}

fn native_gap_without_space_is_word_break(
    current: &str,
    previous: PixelBounds,
    next_char: char,
    next: PixelBounds,
) -> bool {
    if native_bounds_are_on_different_lines(previous, next) {
        return true;
    }

    let gap = native_horizontal_gap(previous, next);
    gap > native_missing_space_gap(previous, next)
        && native_chars_can_break_on_visual_gap(current, next_char)
}

fn native_bounds_are_on_different_lines(previous: PixelBounds, next: PixelBounds) -> bool {
    let overlap = (previous.bottom.min(next.bottom) - previous.top.max(next.top)).max(0.0);
    let min_height = previous.height().min(next.height()).max(1.0);
    let top_delta = (next.top - previous.top).abs();
    overlap / min_height < 0.45 && top_delta > min_height * 0.55
}

fn native_horizontal_gap(previous: PixelBounds, next: PixelBounds) -> f32 {
    (next.left - previous.right).max(0.0)
}

fn native_false_space_gap(previous: PixelBounds, next: PixelBounds) -> f32 {
    previous.height().min(next.height()).clamp(1.0, 48.0) * 0.16
}

fn native_missing_space_gap(previous: PixelBounds, next: PixelBounds) -> f32 {
    previous.height().min(next.height()).clamp(1.0, 48.0) * 0.28
}

fn native_chars_can_merge_across_pdf_space(current: &str, next_char: char) -> bool {
    let Some(previous_char) = current.chars().last() else {
        return false;
    };
    if !native_char_can_join_word(previous_char) || !native_char_can_join_word(next_char) {
        return false;
    }
    if native_token_looks_like_acronym(current) && next_char.is_uppercase() {
        return false;
    }
    previous_char.is_alphabetic() && next_char.is_alphabetic()
        || previous_char.is_lowercase()
        || next_char.is_lowercase()
}

fn native_chars_can_break_on_visual_gap(current: &str, next_char: char) -> bool {
    let Some(previous_char) = current.chars().last() else {
        return false;
    };
    if previous_char == '-' || previous_char == '\u{2010}' || previous_char == '\u{2011}' {
        return false;
    }
    native_char_can_join_word(previous_char) && native_char_can_join_word(next_char)
}

fn native_char_can_join_word(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '\'' | '\u{2019}' | '-')
}

fn native_token_looks_like_acronym(text: &str) -> bool {
    let mut letters = 0usize;
    for ch in text.chars() {
        if !ch.is_alphabetic() {
            continue;
        }
        letters += 1;
        if !ch.is_uppercase() {
            return false;
        }
    }
    (2..=5).contains(&letters)
}

fn pdf_rect_to_pixels(
    rect: PdfRect,
    page_width: f32,
    page_height: f32,
    image_width: u32,
    image_height: u32,
) -> Option<PixelBounds> {
    let left = rect
        .left()
        .value
        .min(rect.right().value)
        .clamp(0.0, page_width);
    let right = rect
        .left()
        .value
        .max(rect.right().value)
        .clamp(0.0, page_width);
    let bottom = rect
        .bottom()
        .value
        .min(rect.top().value)
        .clamp(0.0, page_height);
    let top = rect
        .bottom()
        .value
        .max(rect.top().value)
        .clamp(0.0, page_height);

    if right <= left || top <= bottom {
        return None;
    }

    let image_width = image_width as f32;
    let image_height = image_height as f32;
    let pixel_bounds = PixelBounds {
        left: left / page_width * image_width,
        top: (page_height - top) / page_height * image_height,
        right: right / page_width * image_width,
        bottom: (page_height - bottom) / page_height * image_height,
    };

    if pixel_bounds.left.is_finite()
        && pixel_bounds.top.is_finite()
        && pixel_bounds.right.is_finite()
        && pixel_bounds.bottom.is_finite()
    {
        Some(pixel_bounds)
    } else {
        None
    }
}

fn flush_native_word(
    words: &mut Vec<OcrWord>,
    current: &mut String,
    current_bounds: &mut Option<PixelBounds>,
    image_width: u32,
    image_height: u32,
) {
    let text = current.trim().to_string();
    current.clear();
    let Some(bounds) = current_bounds.take() else {
        return;
    };
    if text.is_empty() {
        return;
    }

    let bounds = expand_native_word_bounds(bounds, image_width, image_height);
    words.push(OcrWord {
        text,
        x: bounds.left,
        y: bounds.top,
        width: bounds.width(),
        height: bounds.height(),
        confidence: 1.0,
    });
}

fn expand_native_word_bounds(
    bounds: PixelBounds,
    image_width: u32,
    image_height: u32,
) -> PixelBounds {
    let side_room = (bounds.width() * 0.015).clamp(0.5, 3.0);
    PixelBounds {
        left: (bounds.left - side_room).max(0.0),
        top: bounds.top.max(0.0),
        right: (bounds.right + side_room).min(image_width as f32),
        bottom: bounds.bottom.min(image_height as f32),
    }
}

fn merge_native_words_using_plain_text(words: Vec<OcrWord>, plain_text: &str) -> Vec<OcrWord> {
    let lookup_text = normalize_pdf_text_for_lookup(plain_text);
    if lookup_text.is_empty() || words.len() < 2 {
        return words;
    }

    let mut merged: Vec<OcrWord> = Vec::with_capacity(words.len());
    for word in words {
        if let Some(previous) = merged.last_mut() {
            let previous_bounds = native_word_bounds(previous);
            let word_bounds = native_word_bounds(&word);
            if native_words_same_line(previous, &word)
                && should_merge_words_from_plain_text(
                    &previous.text,
                    &word.text,
                    previous_bounds,
                    word_bounds,
                    &lookup_text,
                )
            {
                merge_native_words(previous, &word);
                continue;
            }
        }
        merged.push(word);
    }
    merged
}

fn split_native_words_using_plain_text(words: Vec<OcrWord>, plain_text: &str) -> Vec<OcrWord> {
    let plain_tokens = plain_tokens_for_alignment(plain_text);
    if plain_tokens.is_empty() || words.is_empty() {
        return words;
    }

    let mut cursor = 0usize;
    let mut split = Vec::with_capacity(words.len());
    for word in words {
        if let Some((start, parts)) = match_word_to_plain_tokens(&word.text, &plain_tokens, cursor)
        {
            cursor = start + parts.len();
            split.extend(split_native_word_by_plain_parts(word, &parts));
        } else {
            split.push(word);
        }
    }
    split
}

#[derive(Clone, Debug)]
struct PlainToken {
    text: String,
    key: String,
}

const PLAIN_TOKEN_SCAN_WINDOW: usize = 64;
const PLAIN_TOKEN_JOIN_LIMIT: usize = 128;

fn plain_tokens_for_alignment(plain_text: &str) -> Vec<PlainToken> {
    plain_text
        .split_whitespace()
        .filter_map(|text| {
            let key = alignment_key(text);
            (!key.is_empty()).then(|| PlainToken {
                text: text.to_string(),
                key,
            })
        })
        .collect()
}

fn match_word_to_plain_tokens(
    word: &str,
    tokens: &[PlainToken],
    cursor: usize,
) -> Option<(usize, Vec<String>)> {
    let word_key = alignment_key(word);
    if word_key.is_empty() {
        return None;
    }
    let end = tokens
        .len()
        .min(cursor.saturating_add(PLAIN_TOKEN_SCAN_WINDOW));
    for start in cursor..end {
        if let Some(parts) = match_word_at_plain_token(&word_key, tokens, start) {
            return Some((start, parts));
        }
    }
    None
}

fn match_word_at_plain_token(
    word_key: &str,
    tokens: &[PlainToken],
    start: usize,
) -> Option<Vec<String>> {
    let mut joined = String::new();
    let mut parts = Vec::new();
    let end = tokens
        .len()
        .min(start.saturating_add(PLAIN_TOKEN_JOIN_LIMIT));
    for token in &tokens[start..end] {
        joined.push_str(&token.key);
        parts.push(token.text.clone());
        if joined == word_key {
            return Some(parts);
        }
        if !word_key.starts_with(&joined) {
            return None;
        }
    }
    None
}

fn split_native_word_by_plain_parts(word: OcrWord, parts: &[String]) -> Vec<OcrWord> {
    if parts.len() <= 1 {
        return vec![word];
    }
    let weights = parts
        .iter()
        .map(|part| alignment_key(part).chars().count().max(1) as f32)
        .collect::<Vec<_>>();
    let total_weight: f32 = weights.iter().sum();
    if total_weight <= 0.0 {
        return vec![word];
    }

    let mut output = Vec::with_capacity(parts.len());
    let mut x = word.x;
    let right = word.x + word.width;
    for (index, part) in parts.iter().enumerate() {
        let width = if index + 1 == parts.len() {
            (right - x).max(1.0)
        } else {
            (word.width * (weights[index] / total_weight)).max(1.0)
        };
        output.push(OcrWord {
            text: part.clone(),
            x,
            y: word.y,
            width,
            height: word.height,
            confidence: word.confidence,
        });
        x += width;
    }
    output
}

fn alignment_key(text: &str) -> String {
    text.chars()
        .filter(|ch| !matches!(ch, '\u{00ad}' | '\u{200b}') && ch.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn native_words_same_line(previous: &OcrWord, next: &OcrWord) -> bool {
    !native_bounds_are_on_different_lines(native_word_bounds(previous), native_word_bounds(next))
}

fn should_merge_words_from_plain_text(
    left: &str,
    right: &str,
    previous: PixelBounds,
    next: PixelBounds,
    lookup_text: &str,
) -> bool {
    let left = left.trim();
    let right = right.trim();
    if left.is_empty() || right.is_empty() || !word_text_can_merge(left, right) {
        return false;
    }
    if !plain_text_word_fragment_can_merge(left, right, native_pdf_fragment_gap(previous, next)) {
        return false;
    }

    let joined = format!("{left}{right}");
    let spaced = format!("{left} {right}");
    lookup_text.contains(&joined) && !lookup_text.contains(&spaced)
}

fn plain_text_word_fragment_can_merge(left: &str, right: &str, fragment_gap: bool) -> bool {
    if text_ends_with_joining_hyphen(left) {
        return true;
    }
    if !fragment_gap {
        return false;
    }

    let left_len = alphanumeric_len(left);
    let right_len = alphanumeric_len(right);
    let short_left_fragment = left_len <= 2 && right_len >= 3 && starts_with_lowercase(right);
    let short_right_fragment = right_len <= 2 && left_len >= 3 && ends_with_lowercase(left);
    short_left_fragment || short_right_fragment
}

fn native_pdf_fragment_gap(previous: PixelBounds, next: PixelBounds) -> bool {
    native_horizontal_gap(previous, next)
        <= previous.height().min(next.height()).clamp(1.0, 48.0) * 0.35
}

fn text_ends_with_joining_hyphen(text: &str) -> bool {
    text.chars()
        .last()
        .is_some_and(|ch| matches!(ch, '-' | '\u{2010}' | '\u{2011}'))
}

fn alphanumeric_len(text: &str) -> usize {
    text.chars().filter(|ch| ch.is_alphanumeric()).count()
}

fn starts_with_lowercase(text: &str) -> bool {
    text.chars().next().is_some_and(char::is_lowercase)
}

fn ends_with_lowercase(text: &str) -> bool {
    text.chars().last().is_some_and(char::is_lowercase)
}

fn merge_native_words(left: &mut OcrWord, right: &OcrWord) {
    let bounds = native_word_bounds(left).union(native_word_bounds(right));
    left.text.push_str(&right.text);
    left.x = bounds.left;
    left.y = bounds.top;
    left.width = bounds.width();
    left.height = bounds.height();
    left.confidence = left.confidence.min(right.confidence);
}

fn native_word_bounds(word: &OcrWord) -> PixelBounds {
    PixelBounds {
        left: word.x,
        top: word.y,
        right: word.x + word.width,
        bottom: word.y + word.height,
    }
}

fn normalize_pdf_text_for_lookup(text: &str) -> String {
    let cleaned = text
        .chars()
        .filter(|ch| !matches!(ch, '\u{00ad}' | '\u{200b}'))
        .collect::<String>();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clean_native_plain_page_text(text: &str) -> Option<String> {
    // Strip embedded form-feeds (\u{000C}) and broken C0/C1 control characters
    // so page text can never split into extra segments when joined with
    // Word Hunter's form-feed page separator.
    let normalized: String = text
        .replace("\r\n", "\n")
        .chars()
        .filter_map(|ch| match ch {
            '\r' | '\u{000C}' | '\u{2028}' | '\u{2029}' => Some('\n'),
            '\n' | '\t' => Some(ch),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect();
    let cleaned = normalized
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    (!cleaned.is_empty()).then_some(cleaned)
}

fn native_text_layer_looks_corrupted(
    plain_text: &str,
    words: &[OcrWord],
    image_width: u32,
) -> bool {
    let mut corrupt_chars = 0usize;
    let mut non_ws_chars = 0usize;
    for ch in plain_text.chars() {
        if ch.is_whitespace() {
            continue;
        }
        non_ws_chars += 1;
        // Legacy broken OCR/ToUnicode text layers emit replacement chars (\u{FFFD})
        // or C0/C1 control bytes (excluding \u{0002} soft-hyphen used by some PDFs).
        if ch == '\u{FFFD}'
            || matches!(
                ch,
                '\u{0001}'
                    | '\u{0003}'..='\u{0008}'
                    | '\u{000B}'
                    | '\u{000E}'..='\u{001F}'
                    | '\u{007F}'..='\u{009F}'
            )
        {
            corrupt_chars += 1;
        }
    }
    if corrupt_chars >= 3 || (non_ws_chars >= 20 && corrupt_chars * 100 >= non_ws_chars * 2) {
        return true;
    }

    // Broken scanned-PDF invisible layers frequently fuse words across table
    // columns into single absurdly wide body-text boxes (e.g. >55% of page width
    // at normal body-font height). Exclude large display headings (via height),
    // long URLs, and punctuation-only horizontal rules.
    if image_width > 0 {
        let max_w = image_width as f32;
        let body_max_h = max_w * 0.04;
        let mut wide_fused = 0usize;
        for w in words {
            if w.height >= body_max_h || w.width <= max_w * 0.55 {
                continue;
            }
            if !w.text.chars().any(char::is_alphanumeric)
                || w.text.contains("://")
                || w.text.starts_with("www.")
            {
                continue;
            }
            if w.width > max_w * 0.72 {
                return true;
            }
            wide_fused += 1;
            if wide_fused >= 2 {
                return true;
            }
        }
    }
    false
}

fn word_text_can_merge(left: &str, right: &str) -> bool {
    let Some(left_char) = left.chars().last() else {
        return false;
    };
    let Some(right_char) = right.chars().next() else {
        return false;
    };
    (left_char.is_alphanumeric() || matches!(left_char, '-' | '\u{2010}' | '\u{2011}'))
        && right_char.is_alphanumeric()
}

fn native_text_layer_is_useful(words: &[OcrWord]) -> bool {
    let readable_chars = words
        .iter()
        .flat_map(|word| word.text.chars())
        .filter(|ch| ch.is_alphanumeric())
        .count();
    !words.is_empty() && readable_chars >= 20
}

fn native_text_from_words(words: &[OcrWord]) -> String {
    words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

fn native_word_to_line(word: &OcrWord) -> OcrLine {
    OcrLine {
        text: word.text.clone(),
        x: word.x,
        y: word.y,
        width: word.width,
        height: word.height,
        confidence: word.confidence,
    }
}

fn run_page_ocr(
    engine: &OcrEngine,
    image: &RgbImage,
) -> Result<(Vec<OcrLine>, Vec<OcrWord>, String)> {
    let mut results = engine
        .ocr
        .predict(std::slice::from_ref(image))
        .map_err(|err| anyhow::anyhow!("oar-ocr predict failed: {err}"))?;
    let mut regions = results
        .pop()
        .map(|result| result.text_regions)
        .unwrap_or_default();

    if let Some(layout) = &engine.layout {
        match layout.predict(std::slice::from_ref(image)) {
            Ok(layout_result) => {
                if let Some(elements) = layout_result.elements.into_iter().next() {
                    if !elements.is_empty() {
                        reorder_regions_by_layout(
                            &mut regions,
                            elements,
                            layout_result.is_reading_order_sorted,
                        );
                    }
                }
            }
            Err(error) => {
                eprintln!("wordhunter-paddleocr: layout detection skipped on page: {error}");
            }
        }
    }

    let mut lines = Vec::new();
    let mut words = Vec::new();
    let mut text_lines = Vec::new();

    for region in &regions {
        let Some(raw_text) = region.text.as_deref() else {
            continue;
        };
        let text = raw_text.replace('\u{000C}', " ").trim().to_string();
        if text.is_empty() {
            continue;
        }
        let (x, y, width, height) =
            rect_from_bbox(&region.bounding_box, image.width(), image.height())
                .unwrap_or((0.0, 0.0, 1.0, 1.0));
        let confidence = region
            .confidence
            .filter(|c| c.is_finite())
            .unwrap_or(1.0)
            .clamp(0.0, 1.0);
        lines.push(OcrLine {
            text: text.clone(),
            x,
            y,
            width,
            height,
            confidence,
        });
        let region_words = region
            .word_boxes
            .as_deref()
            .and_then(|boxes| {
                merge_ctc_char_boxes(raw_text, boxes, confidence, image.width(), image.height())
            })
            .unwrap_or_else(|| split_line_into_words(&text, x, y, width, height, confidence));
        words.extend(region_words);
        text_lines.push(text);
    }

    Ok((lines, words, text_lines.join("\n")))
}

fn reorder_regions_by_layout(
    regions: &mut Vec<TextRegion>,
    mut elements: Vec<LayoutDetectionElement>,
    is_reading_order_sorted: bool,
) {
    if !is_reading_order_sorted {
        elements.sort_by(|a, b| {
            a.bbox
                .y_min()
                .total_cmp(&b.bbox.y_min())
                .then_with(|| a.bbox.x_min().total_cmp(&b.bbox.x_min()))
        });
    }

    let mut indexed: Vec<(usize, usize, TextRegion)> = regions
        .drain(..)
        .enumerate()
        .map(|(orig_idx, region)| {
            let rank = layout_rank_for_region(&region.bounding_box, &elements);
            (rank, orig_idx, region)
        })
        .collect();
    indexed.sort_by_key(|(rank, orig_idx, _)| (*rank, *orig_idx));
    regions.extend(indexed.into_iter().map(|(_, _, region)| region));
}

fn layout_rank_for_region(bbox: &BoundingBox, elements: &[LayoutDetectionElement]) -> usize {
    let rx1 = bbox.x_min();
    let ry1 = bbox.y_min();
    let rx2 = bbox.x_max();
    let ry2 = bbox.y_max();
    let r_area = ((rx2 - rx1).max(0.0) * (ry2 - ry1).max(0.0)).max(1.0);
    let rcx = (rx1 + rx2) * 0.5;
    let rcy = (ry1 + ry2) * 0.5;

    let mut best_overlap_rank: Option<(f32, usize)> = None;
    let mut center_rank: Option<usize> = None;

    for (idx, elem) in elements.iter().enumerate() {
        let ex1 = elem.bbox.x_min();
        let ey1 = elem.bbox.y_min();
        let ex2 = elem.bbox.x_max();
        let ey2 = elem.bbox.y_max();

        let ix1 = rx1.max(ex1);
        let iy1 = ry1.max(ey1);
        let ix2 = rx2.min(ex2);
        let iy2 = ry2.min(ey2);
        let inter = (ix2 - ix1).max(0.0) * (iy2 - iy1).max(0.0);
        let ratio = inter / r_area;
        if ratio >= 0.25 && best_overlap_rank.is_none_or(|(best, _)| ratio > best) {
            best_overlap_rank = Some((ratio, idx));
        }
        if center_rank.is_none() && rcx >= ex1 && rcx <= ex2 && rcy >= ey1 && rcy <= ey2 {
            center_rank = Some(idx);
        }
    }

    best_overlap_rank
        .map(|(_, idx)| idx)
        .or(center_rank)
        .unwrap_or(usize::MAX)
}

fn merge_ctc_char_boxes(
    raw_text: &str,
    char_boxes: &[BoundingBox],
    confidence: f32,
    image_width: u32,
    image_height: u32,
) -> Option<Vec<OcrWord>> {
    if raw_text.chars().count() != char_boxes.len()
        || char_boxes.is_empty()
        || image_width == 0
        || image_height == 0
    {
        return None;
    }

    let max_w = image_width as f32;
    let max_h = image_height as f32;
    let mut words = Vec::new();
    let mut char_idx = 0usize;

    for segment in raw_text.split_word_bounds() {
        let seg_len = segment.chars().count();
        let seg_boxes = &char_boxes[char_idx..char_idx + seg_len];
        char_idx += seg_len;
        if seg_boxes.is_empty() || !segment.chars().any(char::is_alphanumeric) {
            continue;
        }
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for b in seg_boxes {
            if b.points.is_empty() {
                continue;
            }
            let bx_min = b.x_min();
            let bx_max = b.x_max();
            let by_min = b.y_min();
            let by_max = b.y_max();
            if !bx_min.is_finite()
                || !bx_max.is_finite()
                || !by_min.is_finite()
                || !by_max.is_finite()
            {
                continue;
            }
            min_x = min_x.min(bx_min.min(bx_max));
            min_y = min_y.min(by_min.min(by_max));
            max_x = max_x.max(bx_min.max(bx_max));
            max_y = max_y.max(by_min.max(by_max));
        }
        if !min_x.is_finite()
            || !min_y.is_finite()
            || !max_x.is_finite()
            || !max_y.is_finite()
            || (max_x <= min_x && max_y <= min_y)
        {
            continue;
        }
        min_x = min_x.clamp(0.0, max_w);
        min_y = min_y.clamp(0.0, max_h);
        max_x = max_x.clamp(min_x, max_w);
        max_y = max_y.clamp(min_y, max_h);
        words.push(OcrWord {
            text: segment.to_string(),
            x: min_x,
            y: min_y,
            width: (max_x - min_x).max(1.0),
            height: (max_y - min_y).max(1.0),
            confidence,
        });
    }

    (!words.is_empty()).then_some(words)
}

fn rect_from_bbox(
    bbox: &BoundingBox,
    image_width: u32,
    image_height: u32,
) -> Option<(f32, f32, f32, f32)> {
    let max_w = image_width as f32;
    let max_h = image_height as f32;
    if bbox.points.is_empty()
        || !max_w.is_finite()
        || !max_h.is_finite()
        || max_w <= 0.0
        || max_h <= 0.0
    {
        return None;
    }
    let x_min = bbox.x_min();
    let x_max = bbox.x_max();
    let y_min = bbox.y_min();
    let y_max = bbox.y_max();
    if !x_min.is_finite() || !x_max.is_finite() || !y_min.is_finite() || !y_max.is_finite() {
        return None;
    }
    let min_x = x_min.min(x_max).clamp(0.0, max_w);
    let min_y = y_min.min(y_max).clamp(0.0, max_h);
    let max_x = x_min.max(x_max).clamp(min_x, max_w);
    let max_y = y_min.max(y_max).clamp(min_y, max_h);
    Some((
        min_x,
        min_y,
        (max_x - min_x).max(1.0),
        (max_y - min_y).max(1.0),
    ))
}

fn split_line_into_words(
    text: &str,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    confidence: f32,
) -> Vec<OcrWord> {
    let (spans, total_weight) = weighted_word_spans(text);
    if spans.is_empty() {
        return Vec::new();
    }

    let mut words = Vec::with_capacity(spans.len());
    for span in spans {
        let token_x = x + width * (span.start_weight / total_weight);
        let token_width = width * (span.width_weight / total_weight);
        words.push(OcrWord {
            text: span.text,
            x: token_x,
            y,
            width: token_width.max(1.0),
            height,
            confidence,
        });
    }

    words
}

#[derive(Debug)]
struct WordSpan {
    text: String,
    start_weight: f32,
    width_weight: f32,
}

fn weighted_word_spans(text: &str) -> (Vec<WordSpan>, f32) {
    let mut spans = Vec::new();
    let mut cursor = 0.0f32;
    let mut current = String::new();
    let mut current_start = 0.0f32;
    let mut current_width = 0.0f32;

    for ch in text.chars() {
        let weight = glyph_weight(ch);
        if ch.is_whitespace() {
            push_word_span(&mut spans, &mut current, current_start, current_width);
            current_width = 0.0;
            cursor += weight;
            continue;
        }

        if current.is_empty() {
            current_start = cursor;
        }
        current.push(ch);
        current_width += weight;
        cursor += weight;
    }

    push_word_span(&mut spans, &mut current, current_start, current_width);
    (spans, cursor.max(1.0))
}

fn push_word_span(
    spans: &mut Vec<WordSpan>,
    current: &mut String,
    start_weight: f32,
    width_weight: f32,
) {
    if current.is_empty() {
        return;
    }
    spans.push(WordSpan {
        text: std::mem::take(current),
        start_weight,
        width_weight: width_weight.max(0.25),
    });
}

fn glyph_weight(ch: char) -> f32 {
    if ch.is_whitespace() {
        return 0.55;
    }
    if matches!(ch, 'i' | 'l' | 'I' | 'j' | '!' | '|' | '\'' | '`' | '1') {
        return 0.45;
    }
    if matches!(ch, 'f' | 'r' | 't' | '.' | ',' | ':' | ';') {
        return 0.6;
    }
    if matches!(ch, 'm' | 'w' | 'M' | 'W' | '@' | '%' | '&') {
        return 1.35;
    }
    if ch.is_ascii_digit() {
        return 0.9;
    }
    if ch.is_ascii_uppercase() {
        return 1.08;
    }
    if ch.is_ascii_punctuation() {
        return 0.65;
    }
    if ('\u{2E80}'..='\u{9FFF}').contains(&ch) {
        return 1.8;
    }
    1.0
}
