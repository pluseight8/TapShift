//! Bounded HTTPS range downloads for the pinned guest image and RPMs.

use super::clean_command;
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};

pub(super) fn ranges(
    url: &str,
    bytes: u64,
    chunk_bytes: u64,
    timeout: Duration,
    directory: &Path,
    assembled: &mut File,
) -> Result<(), String> {
    let length = assembled.metadata().map_err(storage)?.len();
    if length == bytes {
        return Ok(());
    }
    // A crash between writing a chunk and returning to this loop may leave a
    // partial tail. Keep only the previous complete chunks.
    let start = if length > bytes {
        0
    } else {
        length / chunk_bytes * chunk_bytes
    };
    assembled.set_len(start).map_err(storage)?;
    assembled.seek(SeekFrom::Start(start)).map_err(storage)?;
    let mut scratch = tempfile::tempfile_in(directory).map_err(storage)?;
    let deadline = Instant::now() + timeout;
    for offset in (start..bytes).step_by(chunk_bytes as usize) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("Время загрузки истекло.".into());
        }
        let length = (bytes - offset).min(chunk_bytes);
        let end = offset + length - 1;
        let range = format!("{offset}-{end}");
        scratch.set_len(0).map_err(storage)?;
        let output = clean_command("curl")
            .args([
                "--disable",
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--http1.1",
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
                "--connect-timeout",
                "10",
                "--max-time",
                &remaining.as_secs().clamp(1, 45).to_string(),
                "--retry",
                "2",
                "--retry-all-errors",
                "--retry-max-time",
                &remaining.as_secs().clamp(1, 100).to_string(),
                "--max-filesize",
                &length.to_string(),
                "--range",
                &range,
                "--write-out",
                "%{response_code} %header{content-range}",
                "--output",
                "/proc/self/fd/0",
            ])
            // Curl opens this anonymous file for output. Its own retry loop
            // can truncate the file without touching the persistent partial.
            .stdin(Stdio::from(scratch.try_clone().map_err(storage)?))
            .arg(url)
            .output()
            .map_err(storage)?;
        if !output.status.success() {
            let detail = String::from_utf8_lossy(&output.stderr);
            let detail: String = detail.trim().chars().take(400).collect();
            return Err(format!("Ошибка загрузки части {range}. {detail}"));
        }
        let header = String::from_utf8_lossy(&output.stdout);
        let header = header.trim();
        if header != format!("206 bytes {range}/{bytes}") && !(length == bytes && header == "200") {
            return Err(format!("Сервер вернул неправильный диапазон {range}."));
        }
        scratch.seek(SeekFrom::Start(0)).map_err(storage)?;
        if scratch.metadata().map_err(storage)?.len() != length
            || io::copy(&mut (&mut scratch).take(length + 1), assembled).map_err(storage)? != length
        {
            return Err(format!("Неверный размер части {range}."));
        }
    }
    Ok(())
}

fn storage(error: io::Error) -> String {
    format!("Не удалось загрузить Android. {error}")
}
