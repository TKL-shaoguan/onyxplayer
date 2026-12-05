//! Screenshot capture: write the current RGBA frame as a PNG.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// Default folder: `$XDG_PICTURES_DIR` (or ~/Pictures) / onyx.
pub fn default_dir() -> PathBuf {
    if let Ok(x) = std::env::var("XDG_PICTURES_DIR") {
        if !x.is_empty() {
            return PathBuf::from(x).join("onyx");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    PathBuf::from(home).join("Pictures").join("onyx")
}

/// Save `rgba` (width*height*4) as a timestamped PNG in `dir`.
///
/// Returns the path written. The filename uses local time to the second plus a
/// short suffix, so repeated shots never overwrite each other.
pub fn save_png(rgba: &[u8], width: usize, height: usize, dir: Option<&Path>) -> Result<PathBuf> {
    let expected = width * height * 4;
    if rgba.len() < expected {
        anyhow::bail!("帧数据长度不足: {} < {}", rgba.len(), expected);
    }
    let dir = dir.map(Path::to_path_buf).unwrap_or_else(default_dir);
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("创建截图目录失败: {}", dir.display()))?;

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs();
    let stamp = format_timestamp(secs);

    let mut path = dir.join(format!("onyx-{stamp}.png"));
    let mut n = 1;
    while path.exists() {
        path = dir.join(format!("onyx-{stamp}-{n}.png"));
        n += 1;
    }

    let img = image::RgbaImage::from_raw(width as u32, height as u32, rgba[..expected].to_vec())
        .ok_or_else(|| anyhow::anyhow!("无法构造图像缓冲"))?;
    img.save(&path)
        .with_context(|| format!("写入截图失败: {}", path.display()))?;
    Ok(path)
}

/// Format a Unix timestamp as `YYYYMMDD-HHMMSS` in UTC.
///
/// Using UTC avoids pulling in a timezone crate; the minute/second precision is
/// what matters for filenames.
fn format_timestamp(unix: u64) -> String {
    let days = (unix / 86_400) as i64;
    let secs_of_day = unix % 86_400;
    let (y, m, d) = civil_from_days(days);
    let hh = secs_of_day / 3600;
    let mm = (secs_of_day % 3600) / 60;
    let ss = secs_of_day % 60;
    format!("{y:04}{m:02}{d:02}-{hh:02}{mm:02}{ss:02}")
}

/// Howard Hinnant's days-from-civil inverse.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_formats() {
        assert_eq!(format_timestamp(0), "19700101-000000");
        // 2020-01-01T00:00:00Z
        assert_eq!(format_timestamp(1_577_836_800), "20200101-000000");
    }
}
