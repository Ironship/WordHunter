use serde_json::{Value, json};
use std::fs::File;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager};

use crate::server::OcrJobState;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub(crate) static GPU_STATUS: Mutex<Option<Value>> = Mutex::new(None);

pub(crate) fn gpu_status_value(status: &str) -> Value {
    let provider = if status != "ready" {
        "cpu"
    } else if cfg!(windows) {
        "directml"
    } else if cfg!(target_os = "linux") {
        "webgpu"
    } else if cfg!(target_os = "macos") {
        "coreml"
    } else {
        "cpu"
    };
    gpu_status_value_with_provider(status, provider)
}

pub(crate) fn gpu_status_value_with_provider(status: &str, provider: &str) -> Value {
    match status {
        "ready" if matches!(provider, "directml" | "webgpu" | "coreml") => {
            json!({ "status": status, "provider": provider })
        }
        "unavailable" => json!({ "status": status, "provider": "cpu" }),
        _ => json!({ "status": "failed", "provider": "cpu" }),
    }
}

/// Parses the runner's `--gpu-status` stdout. A well-formed `{"status": ...}`
/// document is honored as-is (the runner itself only ever emits `ready` or
/// `unavailable`); anything missing/invalid maps to `failed`.
pub(crate) fn parse_gpu_probe_output(stdout: &[u8]) -> Value {
    let parsed = serde_json::from_slice::<Value>(stdout).ok();
    let status = parsed
        .as_ref()
        .and_then(|value| value.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("failed");
    let provider = parsed
        .as_ref()
        .and_then(|value| value.get("provider"))
        .and_then(Value::as_str)
        .unwrap_or("cpu");
    gpu_status_value_with_provider(status, provider)
}

pub(crate) fn platform_gpu_status_without_runner() -> Option<Value> {
    if cfg!(any(windows, target_os = "linux", target_os = "macos")) {
        None
    } else {
        Some(gpu_status_value("unavailable"))
    }
}

pub(crate) fn probe_gpu_status(app_handle: &AppHandle) -> Value {
    if let Some(status) = platform_gpu_status_without_runner() {
        return status;
    }

    let Ok(runner) = find_runner(app_handle) else {
        return gpu_status_value("failed");
    };

    let mut command = Command::new(&runner);
    command
        .arg("--gpu-status")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    if let Some(parent) = runner.parent() {
        command.current_dir(parent);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    let Ok(mut child) = command.spawn() else {
        return gpu_status_value("failed");
    };
    let finish = |output: std::process::Output| -> Value {
        // Honor a well-formed status document even when the runner exits
        // non-zero (e.g. a DirectML warning path or a broken pipe on print) —
        // DirectML session creation can take well over the old 30s deadline
        // on a cold start, and a killed child that already printed its
        // verdict must not mask a working GPU.
        if !output.status.success() && parse_gpu_probe_output(&output.stdout)["status"] == "failed"
        {
            return gpu_status_value("failed");
        }
        parse_gpu_probe_output(&output.stdout)
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    let output = loop {
        match child.try_wait() {
            Ok(Some(_)) => break child.wait_with_output().ok(),
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    if let Some(output) = child.wait_with_output().ok() {
                        return finish(output);
                    }
                    return gpu_status_value("failed");
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(_) => return gpu_status_value("failed"),
        }
    };
    let Some(output) = output else {
        return gpu_status_value("failed");
    };
    finish(output)
}

/// Returns the cached GPU status, probing once on first use. Failed probes are
/// NOT cached — a subsequent call re-probes, so a transient failure (e.g. the
/// runner not being installed yet) is retried instead of being remembered
/// forever. Successful probes ("ready"/"unavailable") are cached.
pub(crate) fn cached_gpu_status(app_handle: &AppHandle) -> Value {
    cached_gpu_status_with(|| probe_gpu_status(app_handle))
}

pub(crate) fn cached_gpu_status_with(probe: impl Fn() -> Value) -> Value {
    if let Some(cached) = GPU_STATUS.lock().ok().and_then(|state| state.clone()) {
        return cached;
    }
    let status = probe();
    if status.get("status").and_then(Value::as_str) != Some("failed")
        && let Ok(mut state) = GPU_STATUS.lock()
    {
        *state = Some(status.clone());
    }
    status
}

#[cfg(test)]
pub(crate) fn reset_gpu_status_cache() {
    if let Ok(mut state) = GPU_STATUS.lock() {
        *state = None;
    }
}

fn runner_name() -> &'static str {
    if cfg!(windows) {
        "wordhunter-paddleocr.exe"
    } else {
        "wordhunter-paddleocr"
    }
}

pub(crate) fn find_runner(app_handle: &AppHandle) -> Result<PathBuf, String> {
    let candidates = runner_candidates(app_handle);
    if let Some(path) = candidates.iter().find(|path| path.is_file()) {
        return Ok(path.clone());
    }

    let searched = candidates
        .iter()
        .map(|path| format!("  - {}", path.display()))
        .collect::<Vec<_>>()
        .join("\n");
    Err(format!(
        "PaddleOCR native runner was not found. Bundle {} under src-tauri/ocr-runtime/bin or set WORDHUNTER_PADDLEOCR_RUNNER.\nSearched:\n{}",
        runner_name(),
        searched
    ))
}

pub(crate) fn image_ocr_runtime_available(app_handle: &AppHandle) -> bool {
    let Ok(runner) = find_runner(app_handle) else {
        return false;
    };
    let Some(bin_dir) = runner.parent() else {
        return false;
    };
    let runtime_dir = if bin_dir.file_name().and_then(|name| name.to_str()) == Some("bin") {
        bin_dir.parent().unwrap_or(bin_dir)
    } else {
        bin_dir
    };
    let models = runtime_dir.join("models");
    has_any_model(
        &models,
        &[
            "pp-ocrv6_medium_det.onnx",
            "pp-ocrv6_small_det.onnx",
            "pp-ocrv6_tiny_det.onnx",
            "ch_PP-OCRv5_mobile_det.onnx",
            "ch_PP-OCRv4_det_infer.onnx",
            "det.onnx",
        ],
    ) && has_any_model(
        &models,
        &[
            "pp-ocrv6_medium_rec.onnx",
            "pp-ocrv6_small_rec.onnx",
            "pp-ocrv6_tiny_rec.onnx",
            "ch_PP-OCRv5_rec_mobile_infer.onnx",
            "ch_PP-OCRv4_rec_infer.onnx",
            "rec.onnx",
        ],
    )
}

fn has_any_model(models: &Path, names: &[&str]) -> bool {
    names.iter().any(|name| models.join(name).is_file())
}

fn runner_candidates(app_handle: &AppHandle) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(path) = std::env::var("WORDHUNTER_PADDLEOCR_RUNNER")
        && !path.trim().is_empty()
    {
        candidates.push(PathBuf::from(path));
    }

    if let Ok(resource_dir) = app_handle.path().resource_dir() {
        candidates.push(
            resource_dir
                .join("ocr-runtime")
                .join("bin")
                .join(runner_name()),
        );
        candidates.push(resource_dir.join("ocr-runtime").join(runner_name()));
    }

    if let Ok(current_exe) = std::env::current_exe()
        && let Some(exe_dir) = current_exe.parent()
    {
        candidates.push(exe_dir.join("ocr-runtime").join("bin").join(runner_name()));
        candidates.push(
            exe_dir
                .join("resources")
                .join("ocr-runtime")
                .join("bin")
                .join(runner_name()),
        );
    }

    candidates.push(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("ocr-runtime")
            .join("bin")
            .join(runner_name()),
    );
    candidates
}

pub(crate) struct RunnerJob<'a> {
    pub input_path: &'a Path,
    pub pages_dir: &'a Path,
    pub json_path: &'a Path,
    pub lang: &'a str,
    pub max_pages: u64,
    pub work_dir: &'a Path,
    pub job_id: &'a str,
    pub jobs: &'a Mutex<OcrJobState>,
}

#[cfg(not(test))]
const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(60 * 60);

#[cfg(test)]
const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(3);

fn attempt_deadline(now: impl Fn() -> Instant) -> Instant {
    now() + ATTEMPT_TIMEOUT
}

pub(crate) fn run_runner(runner: &Path, job: RunnerJob<'_>) -> Result<(), String> {
    run_runner_with_clock(runner, job, Instant::now)
}

/// Like [`run_runner`], but with an injectable clock. Tests use this to
/// simulate a long-running OCR attempt without sleeping for hours.
pub(crate) fn run_runner_with_clock(
    runner: &Path,
    job: RunnerJob<'_>,
    now: impl Fn() -> Instant,
) -> Result<(), String> {
    match run_runner_attempt(runner, &job, "auto", &now, attempt_deadline(&now)) {
        Ok(()) => Ok(()),
        Err(AttemptError::Fatal(error)) => Err(error),
        Err(AttemptError::Retryable(accelerated_error)) => {
            ensure_not_cancelled(&job)?;
            reset_attempt_output(&job)?;
            match run_runner_attempt(runner, &job, "cpu", &now, attempt_deadline(&now)) {
                Ok(()) => Ok(()),
                Err(AttemptError::Fatal(error)) => Err(error),
                Err(AttemptError::Retryable(cpu_error)) => Err(format!(
                    "Accelerated OCR failed; the CPU fallback also failed.\n\nAccelerated attempt:\n{accelerated_error}\n\nCPU fallback:\n{cpu_error}"
                )),
            }
        }
    }
}

enum AttemptError {
    Retryable(String),
    Fatal(String),
}

fn run_runner_attempt(
    runner: &Path,
    job: &RunnerJob<'_>,
    device: &str,
    now: &dyn Fn() -> Instant,
    deadline: Instant,
) -> Result<(), AttemptError> {
    let stdout_path = job.work_dir.join(format!("paddleocr.{device}.stdout.log"));
    let stderr_path = job.work_dir.join(format!("paddleocr.{device}.stderr.log"));
    let stdout = File::create(&stdout_path)
        .map_err(|e| AttemptError::Fatal(format!("could not create OCR stdout log: {e}")))?;
    let stderr = File::create(&stderr_path)
        .map_err(|e| AttemptError::Fatal(format!("could not create OCR stderr log: {e}")))?;

    let mut command = Command::new(runner);
    command
        .arg("--input")
        .arg(job.input_path)
        .arg("--output-dir")
        .arg(job.pages_dir)
        .arg("--json")
        .arg(job.json_path)
        .arg("--lang")
        .arg(job.lang)
        .arg("--max-pages")
        .arg(job.max_pages.to_string())
        .arg("--device")
        .arg(device)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr));
    if let Some(parent) = runner.parent() {
        command.current_dir(parent);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = command.spawn().map_err(|e| {
        AttemptError::Fatal(format!(
            "could not start PaddleOCR runner {}: {e}",
            runner.display()
        ))
    })?;
    loop {
        if is_cancelled(job).map_err(AttemptError::Fatal)? {
            let _ = child.kill();
            let _ = child.wait();
            return Err(AttemptError::Fatal(
                "PaddleOCR import cancelled".to_string(),
            ));
        }
        if let Some(status) = child
            .try_wait()
            .map_err(|e| AttemptError::Fatal(e.to_string()))?
        {
            if status.success() {
                return Ok(());
            }
            return Err(AttemptError::Retryable(format!(
                "PaddleOCR runner failed with exit code {}.\n{}",
                status
                    .code()
                    .map(|code| code.to_string())
                    .unwrap_or_else(|| "unknown".to_string()),
                log_excerpt(&stdout_path, &stderr_path)
            )));
        }
        if now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(AttemptError::Fatal(
                "PaddleOCR import timed out after 1 hour".to_string(),
            ));
        }
        thread::sleep(Duration::from_millis(250));
    }
}

fn is_cancelled(job: &RunnerJob<'_>) -> Result<bool, String> {
    Ok(job
        .jobs
        .lock()
        .map_err(|_| "OCR job state is unavailable".to_string())?
        .is_cancelled(job.job_id))
}

fn ensure_not_cancelled(job: &RunnerJob<'_>) -> Result<(), String> {
    if is_cancelled(job)? {
        return Err("PaddleOCR import cancelled".to_string());
    }
    Ok(())
}

fn reset_attempt_output(job: &RunnerJob<'_>) -> Result<(), String> {
    if job.json_path.exists() {
        fs::remove_file(job.json_path).map_err(|e| {
            format!(
                "could not clear failed OCR output {}: {e}",
                job.json_path.display()
            )
        })?;
    }
    if job.pages_dir.exists() {
        fs::remove_dir_all(job.pages_dir).map_err(|e| {
            format!(
                "could not clear failed OCR pages {}: {e}",
                job.pages_dir.display()
            )
        })?;
    }
    fs::create_dir_all(job.pages_dir).map_err(|e| {
        format!(
            "could not prepare CPU fallback pages {}: {e}",
            job.pages_dir.display()
        )
    })
}

fn log_excerpt(stdout_path: &Path, stderr_path: &Path) -> String {
    let stdout = read_tail(stdout_path);
    let stderr = read_tail(stderr_path);
    match (stdout.is_empty(), stderr.is_empty()) {
        (true, true) => "No runner logs were captured.".to_string(),
        (false, true) => format!("stdout:\n{stdout}"),
        (true, false) => format!("stderr:\n{stderr}"),
        (false, false) => format!("stdout:\n{stdout}\nstderr:\n{stderr}"),
    }
}

fn read_tail(path: &Path) -> String {
    let Ok(bytes) = fs::read(path) else {
        return String::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    let chars = text.chars().collect::<Vec<_>>();
    let start = chars.len().saturating_sub(4000);
    chars[start..].iter().collect::<String>().trim().to_string()
}

#[cfg(test)]
mod gpu_probe_tests {
    use super::{gpu_status_value, parse_gpu_probe_output};

    #[test]
    fn honors_well_formed_status_on_nonzero_exit() {
        let value = parse_gpu_probe_output(br#"{"status":"ready","provider":"directml"}"#);
        assert_eq!(value["status"], "ready");
        assert_eq!(value["provider"], "directml");
    }

    #[test]
    fn honors_unavailable_from_the_runner() {
        let value = parse_gpu_probe_output(br#"{"status":"unavailable","provider":"cpu"}"#);
        assert_eq!(value["status"], "unavailable");
    }

    #[test]
    fn fails_when_stdout_is_empty() {
        let value = parse_gpu_probe_output(b"");
        assert_eq!(value["status"], "failed");
    }

    #[test]
    fn fails_when_stdout_is_not_json() {
        let value = parse_gpu_probe_output(b"DirectML init warning\n{not json");
        assert_eq!(value["status"], "failed");
    }

    #[test]
    fn unknown_status_maps_to_failed() {
        let value = parse_gpu_probe_output(br#"{"status":"bogus","provider":"cpu"}"#);
        assert_eq!(value["status"], "failed");
        assert_eq!(value["provider"], "cpu");
    }

    #[test]
    fn probe_failure_value_uses_cpu_provider() {
        let value = gpu_status_value("failed");
        assert_eq!(value["status"], "failed");
        assert_eq!(value["provider"], "cpu");
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::{RunnerJob, run_runner};
    use crate::server::OcrJobState;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    fn write_runner(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("fake-runner.sh");
        fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).unwrap();
        path
    }

    #[test]
    fn retries_failed_accelerated_ocr_on_cpu_with_clean_output() {
        let temp = tempfile::tempdir().unwrap();
        let invocations = temp.path().join("invocations.txt");
        let runner = write_runner(
            temp.path(),
            &format!(
                r#"
device=""
output_dir=""
json_path=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    --device) device="$2"; shift 2 ;;
    --output-dir) output_dir="$2"; shift 2 ;;
    --json) json_path="$2"; shift 2 ;;
    *) shift ;;
  esac
done
printf '%s\n' "$device" >> '{}'
if [ "$device" = auto ]; then
  printf stale > "$output_dir/stale.png"
  printf stale > "$json_path"
  printf 'WebGPU validation failed' >&2
  exit 1
fi
[ ! -e "$output_dir/stale.png" ]
[ ! -e "$json_path" ]
printf '{{}}' > "$json_path"
"#,
                invocations.display()
            ),
        );
        let input_path = temp.path().join("input.pdf");
        let pages_dir = temp.path().join("pages");
        let json_path = temp.path().join("ocr.json");
        fs::write(&input_path, b"pdf").unwrap();
        fs::create_dir_all(&pages_dir).unwrap();
        let jobs = Mutex::new(OcrJobState::default());

        run_runner(
            &runner,
            RunnerJob {
                input_path: &input_path,
                pages_dir: &pages_dir,
                json_path: &json_path,
                lang: "en",
                max_pages: 1,
                work_dir: temp.path(),
                job_id: "job",
                jobs: &jobs,
            },
        )
        .unwrap();

        assert_eq!(fs::read_to_string(invocations).unwrap(), "auto\ncpu\n");
        assert_eq!(fs::read_to_string(json_path).unwrap(), "{}");
        assert!(!pages_dir.join("stale.png").exists());
    }

    #[test]
    fn does_not_run_cpu_fallback_after_accelerated_success() {
        let temp = tempfile::tempdir().unwrap();
        let invocations = temp.path().join("invocations.txt");
        let runner = write_runner(
            temp.path(),
            &format!(
                r#"
while [ "$#" -gt 0 ]; do
  if [ "$1" = --device ]; then
    printf '%s\n' "$2" >> '{}'
    exit 0
  fi
  shift
done
exit 2
"#,
                invocations.display()
            ),
        );
        let input_path = temp.path().join("input.pdf");
        let pages_dir = temp.path().join("pages");
        let json_path = temp.path().join("ocr.json");
        fs::write(&input_path, b"pdf").unwrap();
        fs::create_dir_all(&pages_dir).unwrap();
        let jobs = Mutex::new(OcrJobState::default());

        run_runner(
            &runner,
            RunnerJob {
                input_path: &input_path,
                pages_dir: &pages_dir,
                json_path: &json_path,
                lang: "en",
                max_pages: 1,
                work_dir: temp.path(),
                job_id: "job",
                jobs: &jobs,
            },
        )
        .unwrap();

        assert_eq!(fs::read_to_string(invocations).unwrap(), "auto\n");
    }
}
