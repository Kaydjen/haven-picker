//! Icons as 32 px PNG files. The shell keeps tens of megabytes in a process that asked it for
//! icons and never gives them back, so the work runs in a short-lived copy of this program
//! (`--extract-icons <list file> <out dir>`); the plugin itself never touches the icon API.

use std::io::BufWriter;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
    GetObjectW, HBITMAP, ReleaseDC,
};
use windows::Win32::UI::Shell::{IShellItem, IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_ICONONLY};
use windows::core::{Interface, PCWSTR};

use crate::platform::{ComGuard, wide};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const ICON_PX: i32 = 32;
const HELPER_TIMEOUT: Duration = Duration::from_secs(120);

/// Runs the helper for `items` (icon file name, shell source) and waits for it.
pub fn extract_in_helper(exe: &Path, items: &[(String, String)], data: &Path, out: &Path) -> bool {
    let list = data.join("icons.todo.txt");
    let text: String = items.iter().fold(String::new(), |mut acc, (n, s)| {
        acc.push_str(n);
        acc.push('\t');
        acc.push_str(s);
        acc.push('\n');
        acc
    });
    if std::fs::create_dir_all(out).is_err() || std::fs::write(&list, text).is_err() {
        return false;
    }
    let child = Command::new(exe)
        .arg("--extract-icons")
        .arg(&list)
        .arg(out)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else { return false };
    let start = Instant::now();
    let ok = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if start.elapsed() < HELPER_TIMEOUT => {
                std::thread::sleep(Duration::from_millis(40));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    let _ = std::fs::remove_file(&list);
    ok
}

/// The helper process: reads `name<TAB>source` lines and writes `<out>/<name>`.
pub fn run_helper(list: &str, out: &str) -> i32 {
    let Ok(text) = std::fs::read_to_string(list) else { return 2 };
    let _com = ComGuard::sta();
    let out = Path::new(out);
    let _ = std::fs::create_dir_all(out);
    for line in text.lines() {
        let Some((name, source)) = line.split_once('\t') else { continue };
        let dest = out.join(name);
        if dest.exists() {
            continue;
        }
        if let Some((w, h, rgba)) = icon_pixels(source)
            && write_png(&dest, w, h, &rgba).is_err()
        {
            let _ = std::fs::remove_file(&dest);
        }
    }
    0
}

fn icon_pixels(source: &str) -> Option<(u32, u32, Vec<u8>)> {
    let w = wide(source);
    // SAFETY: the item, its factory and the bitmap live on this thread; the bitmap is deleted
    // before returning and the pixel buffer is sized from the bitmap's own dimensions.
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None).ok()?;
        let factory: IShellItemImageFactory = item.cast().ok()?;
        let hbm = factory.GetImage(SIZE { cx: ICON_PX, cy: ICON_PX }, SIIGBF_ICONONLY).ok()?;
        let px = bitmap_rgba(hbm);
        let _ = DeleteObject(hbm.into());
        px
    }
}

/// Reads the bitmap as RGBA. The shell hands out straight (not premultiplied) alpha.
///
/// # Safety
/// `hbm` must be a valid bitmap handle.
unsafe fn bitmap_rgba(hbm: HBITMAP) -> Option<(u32, u32, Vec<u8>)> {
    // SAFETY: see the function contract.
    unsafe {
        let mut bm = BITMAP::default();
        if GetObjectW(hbm.into(), std::mem::size_of::<BITMAP>() as i32, Some((&raw mut bm).cast())) == 0 {
            return None;
        }
        let (w, h) = (bm.bmWidth, bm.bmHeight);
        if w <= 0 || h <= 0 || w > 512 || h > 512 {
            return None;
        }
        let mut bi = BITMAPINFO::default();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w;
        bi.bmiHeader.biHeight = -h;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        let mut px = vec![0u8; (w * h * 4) as usize];
        let dc = GetDC(None);
        let lines = GetDIBits(dc, hbm, 0, h as u32, Some(px.as_mut_ptr().cast()), &mut bi, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        if lines == 0 {
            return None;
        }
        let mut any = false;
        for c in px.chunks_exact_mut(4) {
            c.swap(0, 2);
            any |= c[3] != 0;
        }
        any.then_some((w as u32, h as u32, px))
    }
}

fn write_png(dest: &Path, w: u32, h: u32, rgba: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    let tmp = dest.with_extension("tmp");
    let file = std::fs::File::create(&tmp)?;
    let mut enc = png::Encoder::new(BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header()?;
    writer.write_image_data(rgba)?;
    writer.finish()?;
    std::fs::rename(&tmp, dest)?;
    Ok(())
}
