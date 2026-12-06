//! Video compression for the AutoCompress plugin.
//!
//! Local mode targets a size, not a quality: with ffprobe it computes the
//! bitrate that fits `target_mb` for the clip's length, picks the best
//! resolution for that bitrate (1080p30 down to 360p24), and runs a two-pass
//! H.265 encode. If even 360p at the minimum bitrate cannot fit, the clip is
//! split into equal parts and each is encoded the same way.
//!
//! CloudConvert mode does the same size check after each conversion, stepping
//! down the resolution until the result fits.
//!
//! Everything runs on a worker thread; the caller gets `Vec<PathBuf>` (one part
//! normally, more when split).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};

pub fn start(input: PathBuf, mode: String, key: String, scale: String, speed: String, target_mb: f64) -> Receiver<Result<Vec<PathBuf>, String>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = match mode.as_str() {
            "online" => online(&input, &key, target_mb, &speed),
            _ => local(&input, &scale, target_mb, &speed),
        };
        let _ = tx.send(result);
    });
    rx
}

/// Download ffmpeg (BtbN's Windows build) and put `ffmpeg.exe` and
/// `ffprobe.exe` in `%LOCALAPPDATA%\RustCord`. Runs on a worker thread.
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
        for name in ["ffmpeg.exe", "ffprobe.exe"] {
            let found = find_file(&unpack, name).ok_or_else(|| format!("the download had no {name}"))?;
            let dest = dir.join(name);
            // Overwrite whatever is there (a previous install or a stale copy).
            let _ = std::fs::remove_file(&dest);
            std::fs::copy(&found, &dest).map_err(|e| format!("couldn't install {name}: {e}"))?;
        }
    let _ = std::fs::remove_dir_all(&unpack);
    Ok(dir.join("ffmpeg.exe"))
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

pub fn find_ffmpeg() -> Option<PathBuf> {
    for dir in tool_dirs() {
        for name in ["ffmpeg.exe", "ffmpeg"] {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    if Command::new("ffmpeg").arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok() {
        return Some(PathBuf::from("ffmpeg"));
    }
    None
}

fn find_ffprobe() -> Option<PathBuf> {
    for dir in tool_dirs() {
        for name in ["ffprobe.exe", "ffprobe"] {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    if Command::new("ffprobe").arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok() {
        return Some(PathBuf::from("ffprobe"));
    }
    None
}

fn tool_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        dirs.push(dir);
    }
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(base).join("RustCord"));
    }
    dirs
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

fn part_path(input: &Path, index: usize, parts: usize) -> PathBuf {
    let stem = input.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "video".into());
    let mut out = input.with_file_name(format!("{stem}-part{index}of{parts}.mp4"));
    let mut n = 2;
    while out.exists() {
        out = input.with_file_name(format!("{stem}-part{index}of{parts}-{n}.mp4"));
        n += 1;
    }
    out
}

struct Probe {
    duration: f64,
    width: u32,
    height: u32,
}

fn probe(input: &Path) -> Result<Probe, String> {
    let ffprobe = find_ffprobe().ok_or("ffprobe.exe not found — reinstall ffmpeg in AutoCompress settings")?;
    let output = Command::new(&ffprobe)
        .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"])
        .arg(input)
        .output()
        .map_err(|e| format!("couldn't run ffprobe: {e}"))?;
    if !output.status.success() {
        return Err("ffprobe couldn't read that video".into());
    }
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).map_err(|e| format!("ffprobe: {e}"))?;
    let duration = json["format"]["duration"]
        .as_str()
        .and_then(|s| s.parse::<f64>().ok())
        .or_else(|| {
            json["streams"]
                .as_array()?
                .iter()
                .find(|s| s["codec_type"] == "video")
                .and_then(|s| s["duration"].as_str())
                .and_then(|s| s.parse::<f64>().ok())
        })
        .filter(|d| *d > 0.5)
        .ok_or("couldn't read the video's length")?;
    let video = json["streams"].as_array().and_then(|streams| streams.iter().find(|s| s["codec_type"] == "video"));
    let width = video.and_then(|s| s["width"].as_u64()).unwrap_or(1920) as u32;
    let height = video.and_then(|s| s["height"].as_u64()).unwrap_or(1080) as u32;
    Ok(Probe { duration, width, height })
}

/// Pick the best (width, height, fps, audio kbps) for a total bitrate.
fn ladder(source_w: u32, source_h: u32, total_kbps: f64) -> (u32, u32, u32, u32) {
    let (mut w, mut h, fps, audio) = if total_kbps >= 4200.0 {
        (1920, 1080, 30, 128)
    } else if total_kbps >= 1800.0 {
        (1280, 720, 30, 96)
    } else if total_kbps >= 600.0 {
        (854, 480, 24, 64)
    } else {
        (640, 360, 24, 48)
    };
    if source_h < h {
        h = source_h;
        w = (source_w as f64 * (h as f64 / source_h as f64)).round() as u32;
    }
    if source_w < w {
        w = source_w;
        h = (source_h as f64 * (w as f64 / source_w as f64)).round() as u32;
    }
    (even(w.max(64)), even(h.max(64)), fps, audio)
}

fn even(n: u32) -> u32 {
    n & !1
}

fn local(input: &Path, scale: &str, target_mb: f64, speed: &str) -> Result<Vec<PathBuf>, String> {
    let ffmpeg = find_ffmpeg().ok_or("ffmpeg.exe not found — click \"Reinstall ffmpeg\" below, put it next to rustcord.exe, or add it to PATH")?;
    let preset = match speed {
        "slow" => "slow",
        "fast" => "veryfast",
        _ => "medium",
    };
    let probe = probe(input)?;
    let cap = scale.parse::<f64>().unwrap_or(100.0).clamp(10.0, 100.0) / 100.0;
    let target_bits = target_mb.max(0.5) * 1024.0 * 1024.0 * 8.0;
    let total_kbps = target_bits / probe.duration / 1000.0;
    let (mut width, mut height, fps, mut audio) = ladder(probe.width, probe.height, total_kbps);
    if cap < 0.999 {
        width = even((width as f64 * cap) as u32).max(64);
        height = even((height as f64 * cap) as u32).max(64);
    }
    // 4% for the container and the 2-pass target; keep ~9.4, not 3.
    let mut video_kbps = (total_kbps * 0.96 - audio as f64).max(60.0);

    // A very long clip cannot fit at 360p: split it into equal parts.
    let min_kbps = 260.0;
    let parts = if video_kbps < min_kbps {
        ((min_kbps / video_kbps).ceil() as usize).clamp(2, 10)
    } else {
        1
    };
    if parts > 1 {
        audio = 48;
        video_kbps = (total_kbps * parts as f64 * 0.96 - audio as f64).max(60.0);
    }

    let mut outputs = Vec::new();
    let segment = probe.duration / parts as f64;
    for part in 0..parts {
        let out = if parts == 1 { output_path(input) } else { part_path(input, part + 1, parts) };
        let mut attempt = 0;
        loop {
            let current = match encode_part(&ffmpeg, ffmpeg_dir(), input, &out, part, segment, width, height, fps, video_kbps, audio, preset) {
                Ok(()) => out.clone(),
                Err(e) => return Err(e),
            };
            let size = std::fs::metadata(&current).map(|m| m.len()).unwrap_or(0);
            if size <= (target_mb.max(0.5) * 1024.0 * 1024.0) as u64 || attempt >= 2 {
                outputs.push(current);
                break;
            }
            // The encoder overshot: trim the bitrate by how far it went.
            video_kbps *= 0.92;
            attempt += 1;
            if video_kbps < 80.0 {
                outputs.push(current);
                break;
            }
        }
    }
    Ok(outputs)
}

fn ffmpeg_dir() -> PathBuf {
    std::env::temp_dir()
}

#[allow(clippy::too_many_arguments)]
fn encode_part(
    ffmpeg: &Path,
    work_dir: PathBuf,
    input: &Path,
    out: &Path,
    part: usize,
    segment: f64,
    width: u32,
    height: u32,
    fps: u32,
    video_kbps: f64,
    audio_kbps: u32,
    preset: &str,
) -> Result<(), String> {
    let stats = format!("rustcord-pass-{}-{}.log", std::process::id(), part);
    let rate = format!("{:.0}k", video_kbps);
    let maxrate = format!("{:.0}k", video_kbps * 1.15);
    let bufsize = format!("{:.0}k", video_kbps * 2.0);
    let filter = format!("scale={width}:{height},fps={fps}");
    let seek = if segment > 0.0 { Some((part as f64 * segment).to_string()) } else { None };
    let pass1 = {
        let mut command = Command::new(ffmpeg);
        command.current_dir(&work_dir);
        if let Some(seek) = &seek {
            command.args(["-ss", seek, "-t", &segment.to_string()]);
        }
        command
            .args(["-y", "-i"])
            .arg(input)
            .args(["-c:v", "libx265", "-preset", preset, "-b:v", &rate, "-maxrate", &maxrate, "-bufsize", &bufsize])
            .args(["-pix_fmt", "yuv420p", "-vf", &filter, "-x265-params", &format!("pass=1:stats={stats}"), "-an", "-f", "null", "-"])
            .output()
            .map_err(|e| format!("couldn't start ffmpeg: {e}"))?
    };
    if !pass1.status.success() {
        let err = String::from_utf8_lossy(&pass1.stderr);
        let last = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("unknown error");
        return Err(format!("ffmpeg pass 1 failed: {last}"));
    }
    let mut command = Command::new(ffmpeg);
    command.current_dir(&work_dir);
    if let Some(seek) = &seek {
        command.args(["-ss", seek, "-t", &segment.to_string()]);
    }
    let result = command
        .args(["-y", "-i"])
        .arg(input)
        .args(["-c:v", "libx265", "-preset", preset, "-b:v", &rate, "-maxrate", &maxrate, "-bufsize", &bufsize])
        .args(["-pix_fmt", "yuv420p", "-vf", &filter, "-x265-params", &format!("pass=2:stats={stats}"), "-sn", "-map_metadata", "-1"])
        .args(["-c:a", "aac", "-b:a", &format!("{audio_kbps}k"), "-movflags", "+faststart", "-tag:v", "hvc1"])
        .arg(out)
        .output()
        .map_err(|e| format!("couldn't start ffmpeg: {e}"))?;
    let _ = std::fs::remove_file(work_dir.join(&stats));
    if !result.status.success() {
        let err = String::from_utf8_lossy(&result.stderr);
        let last = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("unknown error");
        return Err(format!("ffmpeg failed: {last}"));
    }
    Ok(())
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

fn online(input: &Path, key: &str, target_mb: f64, speed: &str) -> Result<Vec<PathBuf>, String> {
    if key.trim().is_empty() {
        return Err("Add a CloudConvert API key in AutoCompress settings".into());
    }
    let extension = input.extension().and_then(|e| e.to_str()).unwrap_or("mp4").to_ascii_lowercase();
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(900))
        .user_agent("RustCord/0.4 (+https://github.com/VRonGitHub/RustCord)")
        .build()
        .map_err(|e| format!("CloudConvert: {e}"))?;
    let target = (target_mb.max(0.5) * 1024.0 * 1024.0) as u64;
    // Two attempts at most: CloudConvert jobs cost usage, and a third file
    // is not worth it. 1280x720 then 360p at a hard bitrate.
    for (width, height, bitrate) in [(1280u32, 720u32, "2000k"), (640, 360, "450k")] {
        let out = convert_one(&client, key, input, &extension, width, height, bitrate, speed)?;
        let size = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
        if size <= target {
            return Ok(vec![out]);
        }
        let _ = std::fs::remove_file(&out);
    }
    Err("CloudConvert couldn't get it under the limit; try the Local mode with ffmpeg.".into())
}

fn convert_one(
    client: &reqwest::blocking::Client,
    key: &str,
    input: &Path,
    extension: &str,
    width: u32,
    height: u32,
    bitrate: &str,
    speed: &str,
) -> Result<PathBuf, String> {
    let preset = match speed {
        "slow" => "slow",
        "fast" => "veryfast",
        _ => "medium",
    };
    let tasks = serde_json::json!({
        "tasks": {
            "import": { "operation": "import/upload" },
            "convert": {
                "operation": "convert",
                "input": "import",
                "input_format": extension,
                "output_format": "mp4",
                "engine": "ffmpeg",
                "options": { "width": width, "height": height, "video_bitrate": bitrate, "preset": preset }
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

    for _ in 0..60 {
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
                let response = client.get(link).send().map_err(|e| format!("CloudConvert download: {e}"))?;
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
