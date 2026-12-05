//! Video compression for the AutoCompress plugin's "Compress a video…" button.
//!
//! Runs on a worker thread (a video takes minutes): either the local ffmpeg
//! next to RustCord / on PATH, or CloudConvert with the key from the plugin
//! settings. The result lands next to the original as `name-compressed.mp4`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};

pub fn start(input: PathBuf, mode: String, key: String, scale: String) -> Receiver<Result<PathBuf, String>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = match mode.as_str() {
            "online" => online(&input, &key),
            _ => local(&input, &scale),
        };
        let _ = tx.send(result);
    });
    rx
}

/// Download ffmpeg (BtbN's Windows build) and put `ffmpeg.exe` in
/// `%LOCALAPPDATA%\RustCord`. Runs on a worker thread.
pub fn install_ffmpeg() -> Receiver<Result<PathBuf, String>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(download_ffmpeg());
    });
    rx
}

fn install_dir() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
    let dir = base.join("RustCord");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

fn download_ffmpeg() -> Result<PathBuf, String> {
    const URL: &str = "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip";
    let dir = install_dir().ok_or("couldn't find %LOCALAPPDATA%")?;
    let zip = dir.join("ffmpeg-download.zip");
    let unpack = dir.join("ffmpeg-unpack");
    let _ = std::fs::remove_dir_all(&unpack);
    std::fs::create_dir_all(&unpack).map_err(|e| format!("couldn't make {}: {e}", unpack.display()))?;
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(1200))
        .build()
        .map_err(|e| format!("download: {e}"))?;
    let mut response = client.get(URL).send().map_err(|e| format!("download: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("download failed: HTTP {}", response.status()));
    }
    let mut file = std::fs::File::create(&zip).map_err(|e| format!("couldn't save {}: {e}", zip.display()))?;
    std::io::copy(&mut response, &mut file).map_err(|e| format!("download: {e}"))?;
    drop(file);
    let status = Command::new("tar")
        .args(["-xf"])
        .arg(&zip)
        .arg("-C")
        .arg(&unpack)
        .status()
        .map_err(|e| format!("couldn't unpack ffmpeg: {e}"))?;
    let _ = std::fs::remove_file(&zip);
    if !status.success() {
        return Err("couldn't unpack the ffmpeg download".into());
    }
    let found = find_file(&unpack, "ffmpeg.exe").ok_or("the download had no ffmpeg.exe")?;
    let dest = dir.join("ffmpeg.exe");
    std::fs::copy(&found, &dest).map_err(|e| format!("couldn't install ffmpeg: {e}"))?;
    let _ = std::fs::remove_dir_all(&unpack);
    Ok(dest)
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()? {
        let entry = entry.ok()?;
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_file(&path, name) {
                return Some(found);
            }
        } else if path.file_name().is_some_and(|n| n.eq_ignore_ascii_case(name)) {
            return Some(path);
        }
    }
    None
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

fn local(input: &Path, scale: &str) -> Result<PathBuf, String> {
    let ffmpeg = find_ffmpeg().ok_or("ffmpeg.exe not found — click \"Install ffmpeg\" below, put it next to rustcord.exe, or add it to PATH")?;
    let out = output_path(input);
    let factor = scale.parse::<f64>().unwrap_or(100.0) / 100.0;
    let mut command = Command::new(&ffmpeg);
    command.arg("-y").arg("-i").arg(input);
    if factor < 0.999 {
        command.args(["-vf", &format!("scale=trunc(iw*{factor:.4}/2)*2:trunc(ih*{factor:.4}/2)*2")]);
    }
    let result = command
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

pub fn find_ffmpeg() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    for name in ["ffmpeg.exe", "ffmpeg"] {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        let candidate = PathBuf::from(base).join("RustCord").join("ffmpeg.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if Command::new("ffmpeg").arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok() {
        return Some(PathBuf::from("ffmpeg"));
    }
    None
}

fn check(response: reqwest::blocking::Response, what: &str) -> Result<reqwest::blocking::Response, String> {
    if response.status().is_success() {
        return Ok(response);
    }
    let status = response.status();
    let body = response.text().unwrap_or_default();
    let detail: String = body.chars().take(240).collect();
    Err(format!("CloudConvert {what}: {status} — {detail}"))
}

fn online(input: &Path, key: &str) -> Result<PathBuf, String> {
    if key.trim().is_empty() {
        return Err("Add a CloudConvert API key in AutoCompress settings".into());
    }
    let extension = input.extension().and_then(|e| e.to_str()).unwrap_or("mp4").to_ascii_lowercase();
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(900))
        .user_agent("RustCord/0.4 (+https://github.com/VRonGitHub/RustCord)")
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
    let response = client
        .post("https://api.cloudconvert.com/v2/jobs")
        .bearer_auth(key.trim())
        .json(&tasks)
        .send()
        .map_err(|e| format!("CloudConvert: {e}"))?;
    let job: serde_json::Value = check(response, "job")?.json().map_err(|e| format!("CloudConvert: {e}"))?;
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
    let response = client
        .post(upload_url)
        .multipart(form)
        .send()
        .map_err(|e| format!("CloudConvert upload: {e}"))?;
    check(response, "upload")?;

    for _ in 0..300 {
        std::thread::sleep(std::time::Duration::from_secs(3));
        let response = client
            .get(format!("https://api.cloudconvert.com/v2/jobs/{id}"))
            .bearer_auth(key.trim())
            .send()
            .map_err(|e| format!("CloudConvert: {e}"))?;
        let job: serde_json::Value = check(response, "job")?.json().map_err(|e| format!("CloudConvert: {e}"))?;
        match job["data"]["status"].as_str().unwrap_or("") {
            "finished" => {
                let link = job["data"]["tasks"]
                    .as_array()
                    .and_then(|tasks| tasks.iter().find(|t| t["name"] == "export"))
                    .and_then(|task| task["result"]["files"][0]["url"].as_str())
                    .ok_or("CloudConvert: no download URL")?;
                let response = client
                    .get(link)
                    .send()
                    .map_err(|e| format!("CloudConvert download: {e}"))?;
                let bytes = check(response, "download")?.bytes().map_err(|e| format!("CloudConvert download: {e}"))?;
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
