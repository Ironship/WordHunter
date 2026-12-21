use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use ctranslate2::{
    translator::BatchType, ComputeType, Device, TranslationOptions, Translator2, TranslatorConfig,
};
use serde_json::{json, Value};

use super::bpe::BpeTokenizer;
use super::models::{clean_translation, find_model_dir};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

pub fn translate_pair(text: &str, from: &str, to: &str) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Nothing to translate.".to_string());
    }
    let from = super::norm_argos_lang(from);
    let to = super::norm_argos_lang(to);
    if from.is_empty() {
        return Err("Missing source language.".to_string());
    }
    if to.is_empty() {
        return Err("Missing target language.".to_string());
    }
    if from == to {
        return Ok(text.to_string());
    }
    let input = json!({ "text": text, "from": from, "to": to });
    native_ct2_translate_with_pivot(&input)
}

pub fn run_worker() -> i32 {
    let mut body = String::new();
    if std::io::stdin().read_to_string(&mut body).is_err() {
        return 2;
    }
    let Ok(input) = serde_json::from_str::<Value>(&body) else {
        return 2;
    };
    match native_ct2_translate_direct(&input) {
        Ok(translated) => {
            println!("{}", json!({ "translated": translated }));
            0
        }
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

const CT2_TIMED_OUT: &str = "native CTranslate2 timed out";

fn native_ct2_translate(input: &Value) -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut command = Command::new(exe);
    command
        .arg("--ct2-translate")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);

    let mut child = command.spawn().map_err(|e| e.to_string())?;
    // Drain stdout and stderr concurrently BEFORE polling try_wait() to prevent
    // Windows 4 KiB anonymous pipe deadlocks on longer translations.
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut out) = stdout_pipe {
            let _ = out.read_to_end(&mut buf);
        }
        buf
    });
    let stderr_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut err) = stderr_pipe {
            let _ = err.read_to_end(&mut buf);
        }
        buf
    });
    if let Some(mut stdin) = child.stdin.take() {
        let input_bytes = serde_json::to_vec(input).map_err(|e| e.to_string())?;
        if let Err(write_err) = stdin.write_all(&input_bytes) {
            let status_opt = child.try_wait().ok().flatten();
            if status_opt.is_none() {
                let _ = child.kill();
            }
            let status = child.wait().ok();
            let _ = stdout_handle.join();
            let stderr_bytes = stderr_handle.join().unwrap_or_default();
            let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_string();
            if !stderr.is_empty() {
                return Err(stderr);
            }
            if let Some(st) = status {
                if !st.success() {
                    return Err(format!("native CTranslate2 exited with {st}"));
                }
            }
            return Err(format!("failed to write CTranslate2 input: {write_err}"));
        }
    }

    let text_chars = input
        .get("text")
        .and_then(Value::as_str)
        .map_or(0, |t| t.chars().count());
    let timeout = Duration::from_millis(
        std::env::var("WH_NATIVE_CT2_TIMEOUT_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or_else(|| default_timeout_ms(text_chars)),
    );
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            let stdout_bytes = stdout_handle.join().unwrap_or_default();
            let stderr_bytes = stderr_handle.join().unwrap_or_default();
            if status.success() {
                let value: Value = serde_json::from_slice(&stdout_bytes)
                    .map_err(|e| format!("native CTranslate2 returned invalid JSON: {e}"))?;
                return value
                    .get("translated")
                    .and_then(Value::as_str)
                    .map(|v| v.to_string())
                    .ok_or_else(|| "native CTranslate2 returned no translation".to_string());
            }
            let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_string();
            return Err(if stderr.is_empty() {
                format!("native CTranslate2 exited with {status}")
            } else {
                stderr
            });
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stdout_handle.join();
            let _ = stderr_handle.join();
            return Err(CT2_TIMED_OUT.to_string());
        }
        thread::sleep(Duration::from_millis(50));
    }
}

pub(crate) fn default_timeout_ms(text_chars: usize) -> u64 {
    const BASE_MS: u64 = 15_000;
    const PER_100_CHARS_MS: u64 = 1_000;
    const MAX_MS: u64 = 180_000;
    (BASE_MS + (text_chars as u64 / 100) * PER_100_CHARS_MS).min(MAX_MS)
}

fn native_ct2_translate_with_pivot(input: &Value) -> Result<String, String> {
    let text = input
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let from = input
        .get("from")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let to = input
        .get("to")
        .and_then(Value::as_str)
        .unwrap_or("pl")
        .to_string();

    if find_model_dir(&from, &to).is_some() {
        match native_ct2_translate(input) {
            Ok(translated) => return Ok(translated),
            Err(direct_err) => {
                if from.is_empty() || from == "en" || to == "en" || direct_err == CT2_TIMED_OUT {
                    return Err(direct_err);
                }
                let step1 = json!({ "text": text, "from": from, "to": "en" });
                let english = native_ct2_translate(&step1).map_err(|pivot_err| {
                    format!("{direct_err}; pivot {from}->en also failed: {pivot_err}")
                })?;
                let step2 = json!({ "text": english, "from": "en", "to": to });
                return native_ct2_translate(&step2).map_err(|pivot_err| {
                    format!("{direct_err}; pivot en->{to} also failed: {pivot_err}")
                });
            }
        }
    }

    if from.is_empty() || from == "en" || to == "en" {
        return Err(format!(
            "Offline pack not found for {from}->{to}. Download it in Settings → Translator."
        ));
    }
    // Check both pivot packs exist BEFORE launching expensive step 1 inference.
    if find_model_dir(&from, "en").is_none() || find_model_dir("en", &to).is_none() {
        return Err(format!(
            "Offline pack not found for {from}->{to} (pivot requires {from}->en and en->{to}). Download it in Settings → Translator."
        ));
    }
    let step1 = json!({ "text": text, "from": from, "to": "en" });
    let english = native_ct2_translate(&step1).map_err(|pivot_err| {
        format!("Offline pack {from}->{to} not found; pivot {from}->en failed: {pivot_err}")
    })?;
    let step2 = json!({ "text": english, "from": "en", "to": to });
    native_ct2_translate(&step2).map_err(|pivot_err| {
        format!("Offline pack {from}->{to} not found; pivot en->{to} failed: {pivot_err}")
    })
}

fn native_ct2_translate_direct(input: &Value) -> Result<String, String> {
    let text = input
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let from = input
        .get("from")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let to = input
        .get("to")
        .and_then(Value::as_str)
        .unwrap_or("pl")
        .to_string();
    if text.is_empty() {
        return Ok(String::new());
    }
    let model_dir = find_model_dir(&from, &to)
        .ok_or_else(|| format!("native CTranslate2 model was not found for {from}->{to}"))?;
    translate_with_ct2_model(&model_dir, &text).map(clean_translation)
}

fn translate_with_ct2_model(model_dir: &Path, text: &str) -> Result<String, String> {
    let ctranslate_model = model_dir.join("model");
    let options = TranslationOptions {
        max_batch_size: 1024,
        batch_type: BatchType::Tokens,
        beam_size: 4,
        length_penalty: 0.2,
        replace_unknowns: true,
        max_decoding_length: 512,
        ..TranslationOptions::default()
    };
    let config = TranslatorConfig {
        device: Device::Cpu,
        compute_type: ComputeType::Default,
        num_threads_per_replica: 2,
        ..TranslatorConfig::default()
    };
    if model_dir.join("sentencepiece.model").is_file() {
        let spm = model_dir.join("sentencepiece.model");
        let tokenizer = ctranslate2::tokenizer::sentencepiece::Tokenizer::from_file(&spm, &spm)
            .map_err(|e| format!("failed to load SentencePiece tokenizer: {e}"))?;
        return translate_with_tokenizer(&ctranslate_model, tokenizer, text, options, &config);
    }
    if model_dir.join("bpe.model").is_file() {
        let tokenizer = BpeTokenizer::from_model_dir(model_dir)?;
        return translate_with_tokenizer(&ctranslate_model, tokenizer, text, options, &config);
    }
    Err("unsupported native tokenizer".to_string())
}

fn translate_with_tokenizer<T: ctranslate2::Tokenizer>(
    model_dir: &Path,
    tokenizer: T,
    text: &str,
    options: TranslationOptions,
    config: &TranslatorConfig,
) -> Result<String, String> {
    let translator = Translator2::new(model_dir, config, tokenizer)
        .map_err(|e| format!("failed to create CTranslate2 translator: {e}"))?;
    let lines = translation_segments(text);
    let sentences = lines.iter().flatten().cloned().collect::<Vec<_>>();
    if sentences.is_empty() {
        return Err("CTranslate2 returned no translation".to_string());
    }
    let mut translated = translator
        .translate_batch(&sentences, options)
        .map_err(|e| format!("CTranslate2 translation failed: {e}"))?
        .into_iter()
        .map(|(translated, _)| translated);
    let mut output = Vec::with_capacity(lines.len());
    for line in &lines {
        let parts = line
            .iter()
            .map(|_| translated.next().unwrap_or_default())
            .collect::<Vec<_>>();
        output.push(join_sentences(&parts));
    }
    Ok(output.join("\n"))
}

const MAX_UNSPLIT_LINE_CHARS: usize = 300;

pub(crate) fn translation_segments(text: &str) -> Vec<Vec<String>> {
    let mut lines: Vec<String> = Vec::new();
    let mut continues = false;
    for line in text.lines().map(str::trim) {
        match lines.last_mut() {
            Some(previous) if continues && !line.is_empty() => {
                previous.push(' ');
                previous.push_str(line);
            }
            _ => lines.push(line.to_string()),
        }
        continues = !line.is_empty() && !line.ends_with(is_line_final);
    }
    lines
        .iter()
        .map(|line| {
            if line.is_empty() {
                Vec::new()
            } else if line.chars().count() <= MAX_UNSPLIT_LINE_CHARS {
                vec![line.clone()]
            } else {
                split_sentences(line)
            }
        })
        .collect()
}

fn is_line_final(ch: char) -> bool {
    is_sentence_end(ch) || matches!(ch, ':' | ';') || is_closing(ch)
}

fn is_sentence_end(ch: char) -> bool {
    matches!(ch, '.' | '!' | '?' | '…' | '。' | '！' | '？')
}

fn is_closing(ch: char) -> bool {
    matches!(
        ch,
        '"' | '\'' | '»' | '«' | '”' | '“' | '’' | ')' | '」' | '』' | '）'
    )
}

fn split_sentences(line: &str) -> Vec<String> {
    let chars = line.chars().collect::<Vec<_>>();
    let mut sentences = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if !is_sentence_end(ch) {
            index += 1;
            continue;
        }
        let mut end = index;
        while chars
            .get(end + 1)
            .is_some_and(|next| is_sentence_end(*next) || is_closing(*next))
        {
            end += 1;
        }
        let ends = if matches!(ch, '。' | '！' | '？') {
            true
        } else {
            let next = chars[end + 1..].iter().find(|n| !n.is_whitespace());
            chars.get(end + 1).is_some_and(|n| n.is_whitespace())
                && next.is_some_and(|n| !n.is_lowercase())
                && (ch != '.' || !ends_with_abbreviation(&chars[start..index]))
        };
        if ends {
            let sentence = chars[start..=end].iter().collect::<String>();
            if !sentence.trim().is_empty() {
                sentences.push(sentence.trim().to_string());
            }
            start = end + 1;
        }
        index = end + 1;
    }
    let rest = chars[start..].iter().collect::<String>();
    if !rest.trim().is_empty() {
        sentences.push(rest.trim().to_string());
    }
    sentences
}

fn ends_with_abbreviation(before: &[char]) -> bool {
    const ABBREVIATIONS: &[&str] = &[
        "bzw", "ca", "dr", "etc", "evtl", "ggf", "inkl", "jr", "mme", "mr", "mrs", "ms", "nr",
        "prof", "sr", "sra", "st", "str", "usw", "vgl", "vs",
    ];
    let word = before
        .iter()
        .rev()
        .take_while(|ch| ch.is_alphanumeric())
        .collect::<String>()
        .chars()
        .rev()
        .collect::<String>()
        .to_lowercase();
    !word.is_empty()
        && (word.chars().all(|ch| ch.is_ascii_digit())
            || word.chars().count() == 1
            || ABBREVIATIONS.contains(&word.as_str()))
}

fn join_sentences(parts: &[String]) -> String {
    let mut joined = String::new();
    for part in parts.iter().map(|p| p.trim()).filter(|p| !p.is_empty()) {
        let no_space = joined.chars().next_back().is_some_and(is_cjk)
            || part.chars().next().is_some_and(is_cjk);
        if !joined.is_empty() && !no_space {
            joined.push(' ');
        }
        joined.push_str(part);
    }
    joined
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch,
        '\u{3000}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{ff00}'..='\u{ffef}'
    )
}
