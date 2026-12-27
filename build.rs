use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

fn render_icon_rgba(size: u32) -> Vec<u8> {
    let mut bgra = Vec::with_capacity((size * size * 4) as usize);
    let s = size as f32;
    let center = (s - 1.0) * 0.5;
    let half = s * 0.4375;
    let corner = s * 0.172;
    let scale = s / 32.0;

    let sdf_rrect = |px: f32, py: f32| -> f32 {
        let dx = (px - center).abs() - (half - corner);
        let dy = (py - center).abs() - (half - corner);
        let out = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt();
        let inside = dx.max(dy).min(0.0);
        out + inside - corner
    };

    let sdf_seg = |px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32| -> f32 {
        let pax = px - ax;
        let pay = py - ay;
        let bax = bx - ax;
        let bay = by - ay;
        let h = ((pax * bax + pay * bay) / (bax * bax + bay * bay)).clamp(0.0, 1.0);
        let dx = pax - bax * h;
        let dy = pay - bay * h;
        (dx * dx + dy * dy).sqrt()
    };

    // ICO BMP rows are stored bottom-up.
    for y_inv in 0..size {
        let y = size - 1 - y_inv;
        for x in 0..size {
            let px = x as f32;
            let py = y as f32;
            let d_box = sdf_rrect(px, py);
            let box_alpha = (0.5 - d_box).clamp(0.0, 1.0);
            if box_alpha <= 0.0 {
                bgra.extend_from_slice(&[0, 0, 0, 0]);
                continue;
            }
            let mut r = 24.0_f32;
            let mut g = 24.0_f32;
            let mut b = 27.0_f32;

            let edge = (1.0 - ((d_box + scale).abs() - 0.35 * scale).max(0.0) * 1.4 / scale)
                .clamp(0.0, 1.0);
            let edge_mix = edge * 0.65;
            r = r * (1.0 - edge_mix) + 74.0 * edge_mix;
            g = g * (1.0 - edge_mix) + 74.0 * edge_mix;
            b = b * (1.0 - edge_mix) + 86.0 * edge_mix;

            let d_left = sdf_seg(px, py, 9.0 * scale, 9.8 * scale, 15.5 * scale, 22.4 * scale);
            let d_right = sdf_seg(px, py, 22.0 * scale, 9.8 * scale, 15.5 * scale, 22.4 * scale);
            let v_alpha = (2.1 * scale - d_left.min(d_right)).clamp(0.0, 1.0);

            r = r * (1.0 - v_alpha) + 242.0 * v_alpha;
            g = g * (1.0 - v_alpha) + 242.0 * v_alpha;
            b = b * (1.0 - v_alpha) + 244.0 * v_alpha;

            bgra.push(b.round().clamp(0.0, 255.0) as u8);
            bgra.push(g.round().clamp(0.0, 255.0) as u8);
            bgra.push(r.round().clamp(0.0, 255.0) as u8);
            bgra.push((box_alpha * 255.0).round().clamp(0.0, 255.0) as u8);
        }
    }
    bgra
}

fn write_ico(path: &Path) -> std::io::Result<()> {
    let sizes = [16u32, 32, 48];
    let mut images: Vec<(u32, Vec<u8>)> = Vec::with_capacity(sizes.len());
    for s in sizes {
        let mut img = Vec::new();
        let bgra = render_icon_rgba(s);
        let mask_stride = s.div_ceil(32) * 4;
        let mask_len = (mask_stride * s) as usize;
        // BITMAPINFOHEADER (40 bytes)
        img.extend_from_slice(&40u32.to_le_bytes());
        img.extend_from_slice(&(s as i32).to_le_bytes());
        img.extend_from_slice(&((s * 2) as i32).to_le_bytes());
        img.extend_from_slice(&1u16.to_le_bytes());
        img.extend_from_slice(&32u16.to_le_bytes());
        img.extend_from_slice(&0u32.to_le_bytes());
        img.extend_from_slice(&((bgra.len() + mask_len) as u32).to_le_bytes());
        img.extend_from_slice(&[0u8; 16]);
        img.extend_from_slice(&bgra);
        img.extend(std::iter::repeat_n(0u8, mask_len));
        images.push((s, img));
    }

    let mut out = File::create(path)?;
    // ICONDIR header
    out.write_all(&0u16.to_le_bytes())?;
    out.write_all(&1u16.to_le_bytes())?;
    out.write_all(&(images.len() as u16).to_le_bytes())?;

    let mut offset = 6u32 + (images.len() as u32) * 16;
    for (s, img) in &images {
        out.write_all(&[*s as u8, *s as u8, 0, 0])?;
        out.write_all(&1u16.to_le_bytes())?;
        out.write_all(&32u16.to_le_bytes())?;
        out.write_all(&(img.len() as u32).to_le_bytes())?;
        out.write_all(&offset.to_le_bytes())?;
        offset += img.len() as u32;
    }
    for (_, img) in &images {
        out.write_all(img)?;
    }
    Ok(())
}

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(st) = Command::new("rc.exe").arg("/?").output() {
        if st.status.success() || !st.stdout.is_empty() || !st.stderr.is_empty() {
            return Some(PathBuf::from("rc.exe"));
        }
    }
    let kits = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let entries = fs::read_dir(kits).ok()?;
    let mut versions: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path().join("x64").join("rc.exe"))
        .filter(|p| p.is_file())
        .collect();
    versions.sort();
    versions.pop()
}

fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
        let manifest_path = manifest_dir.join("app.manifest");
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}",
            manifest_path.display()
        );

        let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
        let ico_path = out_dir.join("victus_control.ico");
        let rc_path = out_dir.join("victus_control.rc");
        let res_path = out_dir.join("victus_control.res");
        if write_ico(&ico_path).is_ok() {
            let escaped = ico_path.display().to_string().replace('\\', "\\\\");
            let rc_body = format!("1 ICON \"{escaped}\"\n");
            if fs::write(&rc_path, rc_body).is_ok() {
                if let Some(rc_exe) = find_rc_exe() {
                    let ok = Command::new(rc_exe)
                        .args(["/nologo", "/fo"])
                        .arg(&res_path)
                        .arg(&rc_path)
                        .status()
                        .map(|s| s.success())
                        .unwrap_or(false);
                    if ok && res_path.is_file() {
                        println!("cargo:rustc-link-arg-bins={}", res_path.display());
                    }
                }
            }
        }
    }
}
