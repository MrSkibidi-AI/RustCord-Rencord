//! Video compression for the AutoCompress plugin's "Compress a video…" button.
//!
//! Runs on a worker thread (a video takes minutes): either the local ffmpeg
//! next to RustCord / on PATH, or CloudConvert with the key from the plugin
//! settings. The result lands next to the original as `name-compressed.mp4`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};

pub fn start(input: PathBuf, mode: String, key: String) -> Receiver<Result<PathBuf, String>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = match mode.as_str() {
            "online" => online(&input, &key),
            _ => local(&input),
        };
        let _ = tx.send(result);
    });
    rx
}

fn output_path(input: &Path) -> PathBuf {
    let stem = input.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "video".into());
    let mut out = input.with_file_name(format!("{stem}-compressed.mp4"));
    let mut n = 2;
    while out.exists() {
        out = input.with_file_name(format!("{stem}-compressed-{n}.mp4"));
        n += 1;
    }
    out
}

fn local(input: &Path) -> Result<PathBuf, String> {
    let ffmpeg = find_ffmpeg().ok_or("ffmpeg.exe not found — put it next to rustcord.exe or on PATH")?;
    let out = output_path(input);
    let result = Command::new(&ffmpeg)
        .arg("-y")
        .arg("-i")
        .arg(input)
        .args(["-c:v", "libx264", "-preset", "veryfast", "-crf", "28", "-c:a", "aac", "-b:a", "128k", "-movflags", "+faststart"])
        .arg(&out)
        .output()
        .map_err(|e| format!("couldn't start ffmpeg: {e}"))?;
    if !result.status.success() {
        let err = String::from_utf8_lossy(&result.stderr);
        let last = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("unknown error");
        return Err(format!("ffmpeg failed: {last}"));
    }
    Ok(out)
}

fn find_ffmpeg() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    for name in ["ffmpeg.exe", "ffmpeg"] {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if Command::new("ffmpeg").arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok() {
        return Some(PathBuf::from("ffmpeg"));
    }
    None
}

fn online(input: &Path, key: &str) -> Result<PathBuf, String> {
    if key.trim().is_empty() {
        return Err("Add a CloudConvert API key in AutoCompress settings".into());
    }
    let extension = input.extension().and_then(|e| e.to_str()).unwrap_or("mp4").to_ascii_lowercase();
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(900))
        .build()
        .map_err(|e| format!("CloudConvert: {e}"))?;
    let tasks = serde_json::json!({
        "tasks": {
            "import": { "operation": "import/upload" },
            "convert": {
                "operation": "convert",
                "input": "import",
                "input_format": extension,
                "output_format": "mp4",
                "engine": "ffmpeg",
                "options": { "crf": 28, "preset": "veryfast" }
            },
            "export": { "operation": "export/url", "input": "convert" }
        }
    });
    let job: serde_json::Value = client
        .post("https://api.cloudconvert.com/v2/jobs")
        .bearer_auth(key.trim())
        .json(&tasks)
        .send()
        .map_err(|e| format!("CloudConvert: {e}"))?
        .error_for_status()
        .map_err(|e| format!("CloudConvert: {e}"))?
        .json()
        .map_err(|e| format!("CloudConvert: {e}"))?;
    let id = job["data"]["id"].as_str().ok_or("CloudConvert: no job id")?.to_string();
    let import = job["data"]["tasks"]
        .as_array()
        .and_then(|tasks| tasks.iter().find(|t| t["name"] == "import"))
        .ok_or("CloudConvert: no upload task")?;
    let upload_url = import["result"]["form"]["url"].as_str().ok_or("CloudConvert: no upload URL")?;
    let mut form = reqwest::blocking::multipart::Form::new();
    if let Some(parameters) = import["result"]["form"]["parameters"].as_object() {
        for (name, value) in parameters {
            form = form.text(name.clone(), value.as_str().unwrap_or_default().to_string());
        }
    }
    form = form.file("file", input).map_err(|e| format!("CloudConvert upload: {e}"))?;
    client
        .post(upload_url)
        .multipart(form)
        .send()
        .map_err(|e| format!("CloudConvert upload: {e}"))?
        .error_for_status()
        .map_err(|e| format!("CloudConvert upload: {e}"))?;

    for _ in 0..300 {
        std::thread::sleep(std::time::Duration::from_secs(3));
        let job: serde_json::Value = client
            .get(format!("https://api.cloudconvert.com/v2/jobs/{id}"))
            .bearer_auth(key.trim())
            .send()
            .map_err(|e| format!("CloudConvert: {e}"))?
            .error_for_status()
            .map_err(|e| format!("CloudConvert: {e}"))?
            .json()
            .map_err(|e| format!("CloudConvert: {e}"))?;
        match job["data"]["status"].as_str().unwrap_or("") {
            "finished" => {
                let link = job["data"]["tasks"]
                    .as_array()
                    .and_then(|tasks| tasks.iter().find(|t| t["name"] == "export"))
                    .and_then(|task| task["result"]["files"][0]["url"].as_str())
                    .ok_or("CloudConvert: no download URL")?;
                let bytes = client
                    .get(link)
                    .send()
                    .map_err(|e| format!("CloudConvert download: {e}"))?
                    .error_for_status()
                    .map_err(|e| format!("CloudConvert download: {e}"))?
                    .bytes()
                    .map_err(|e| format!("CloudConvert download: {e}"))?;
                let out = output_path(input);
                std::fs::write(&out, &bytes).map_err(|e| format!("couldn't save {}: {e}", out.display()))?;
                return Ok(out);
            }
            "error" => return Err(job["data"]["message"].as_str().unwrap_or("CloudConvert failed").into()),
            _ => {}
        }
    }
    Err("CloudConvert took too long".into())
}
