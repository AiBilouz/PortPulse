use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let ico_path = out_dir.join("app.ico");
    let manifest_path = out_dir.join("app.manifest");
    let rc_path = out_dir.join("app.rc");
    let res_obj_path = out_dir.join("app_res.o");

    // 1. Procedural 4x4 supersampled multi-resolution RGBA Windows icon (16, 32, 48px)
    let ico_bytes = generate_ico(&[16, 32, 48]);
    fs::write(&ico_path, ico_bytes).expect("failed to write app.ico");

    // 2. Modern Windows 10/11 Per-Monitor V2 DPI + Common Controls v6 manifest
    let manifest = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity version="1.0.0.0" processorArchitecture="amd64" name="PortPulse.App" type="win32"/>
  <description>PortPulse - Real-Time Network Port &amp; System Telemetry Console</description>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0"
        processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    </windowsSettings>
  </application>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
</assembly>
"#;
    fs::write(&manifest_path, manifest).expect("failed to write app.manifest");

    let ico_rc = ico_path.to_string_lossy().replace('\\', "/");
    let manifest_rc = manifest_path.to_string_lossy().replace('\\', "/");
    let rc_content = format!("1 ICON \"{}\"\n1 24 \"{}\"\n", ico_rc, manifest_rc);
    fs::write(&rc_path, rc_content).expect("failed to write app.rc");

    let status = Command::new("windres")
        .arg(&rc_path)
        .arg("-O")
        .arg("coff")
        .arg("-o")
        .arg(&res_obj_path)
        .status();

    if let Ok(s) = status {
        if s.success() {
            println!("cargo:rustc-link-arg={}", res_obj_path.display());
        } else {
            println!("cargo:warning=windres returned non-zero status; icon/manifest skipped");
        }
    } else {
        println!("cargo:warning=windres not found; icon/manifest skipped");
    }
}

fn generate_ico(sizes: &[u32]) -> Vec<u8> {
    let mut images: Vec<(u32, Vec<u8>)> = Vec::with_capacity(sizes.len());
    for &size in sizes {
        images.push((size, render_icon_dib(size)));
    }

    let count = images.len() as u16;
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());

    let mut offset = 6u32 + 16u32 * (images.len() as u32);
    for (size, dib) in &images {
        let dim = if *size >= 256 { 0u8 } else { *size as u8 };
        out.push(dim);
        out.push(dim);
        out.push(0);
        out.push(0);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(dib.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += dib.len() as u32;
    }

    for (_, dib) in images {
        out.extend_from_slice(&dib);
    }
    out
}

fn render_icon_dib(size: u32) -> Vec<u8> {
    let w = size as i32;
    let h = size as i32;
    let mut dib = Vec::new();

    dib.extend_from_slice(&40u32.to_le_bytes());
    dib.extend_from_slice(&w.to_le_bytes());
    dib.extend_from_slice(&(h * 2).to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes());
    dib.extend_from_slice(&32u16.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&((w * h * 4) as u32).to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());

    let mut pixels = vec![[0u8; 4]; (size * size) as usize];
    for py in 0..size {
        for px in 0..size {
            let mut acc = [0.0f32; 4];
            for sy in 0..4 {
                for sx in 0..4 {
                    let u = (px as f32 + (sx as f32 + 0.5) * 0.25) / size as f32;
                    let v = (py as f32 + (sy as f32 + 0.5) * 0.25) / size as f32;
                    let c = sample_pulse_icon(u, v);
                    acc[0] += c[0] * c[3];
                    acc[1] += c[1] * c[3];
                    acc[2] += c[2] * c[3];
                    acc[3] += c[3];
                }
            }
            let a = (acc[3] / 16.0).clamp(0.0, 1.0);
            let (r, g, b) = if a > 1e-4 {
                (
                    (acc[0] / acc[3]).clamp(0.0, 1.0),
                    (acc[1] / acc[3]).clamp(0.0, 1.0),
                    (acc[2] / acc[3]).clamp(0.0, 1.0),
                )
            } else {
                (0.0, 0.0, 0.0)
            };
            let idx = (py * size + px) as usize;
            pixels[idx] = [
                (b * 255.0).round() as u8,
                (g * 255.0).round() as u8,
                (r * 255.0).round() as u8,
                (a * 255.0).round() as u8,
            ];
        }
    }

    for py in (0..size).rev() {
        for px in 0..size {
            dib.extend_from_slice(&pixels[(py * size + px) as usize]);
        }
    }

    let mask_row_bytes = ((size + 31) / 32) * 4;
    for py in (0..size).rev() {
        let mut row = vec![0u8; mask_row_bytes as usize];
        for px in 0..size {
            let alpha = pixels[(py * size + px) as usize][3];
            if alpha < 16 {
                row[(px / 8) as usize] |= 1 << (7 - (px % 8));
            }
        }
        dib.extend_from_slice(&row);
    }

    dib
}

fn sdf_round_rect(x: f32, y: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let dx = (x - cx).abs() - hw + r;
    let dy = (y - cy).abs() - hh + r;
    let outside = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt();
    let inside = dx.max(dy).min(0.0);
    outside + inside - r
}

fn dist_to_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let abx = bx - ax;
    let aby = by - ay;
    let len2 = abx * abx + aby * aby;
    let t = if len2 > 1e-6 {
        (((px - ax) * abx + (py - ay) * aby) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let cx = ax + abx * t;
    let cy = ay + aby * t;
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
}

/// Renders a glowing emerald/cyan radar-pulse squircle icon.
fn sample_pulse_icon(u: f32, v: f32) -> [f32; 4] {
    let d_bg = sdf_round_rect(u, v, 0.5, 0.5, 0.45, 0.45, 0.21);
    if d_bg > 0.0 {
        return [0.0, 0.0, 0.0, 0.0];
    }

    // Deep carbon background with subtle radial emerald glow
    let dist_center = ((u - 0.5).powi(2) + (v - 0.5).powi(2)).sqrt();
    let radial = (1.0 - dist_center * 1.7).clamp(0.0, 1.0);
    let mut r = 0.045 + radial * 0.025;
    let mut g = 0.065 + radial * 0.085;
    let mut b = 0.085 + radial * 0.070;

    // Subtle crisp outer rim
    if d_bg > -0.028 {
        r += 0.08;
        g += 0.28;
        b += 0.24;
    }

    // Concentric radar ring
    let ring = (dist_center - 0.30).abs();
    if ring < 0.025 {
        let k = 1.0 - ring / 0.025;
        r += 0.02 * k;
        g += 0.22 * k;
        b += 0.26 * k;
    }

    // Crisp EKG / network pulse waveform across the center
    let pts: [(f32, f32); 7] = [
        (0.14, 0.53),
        (0.30, 0.53),
        (0.39, 0.26),
        (0.50, 0.74),
        (0.61, 0.38),
        (0.69, 0.53),
        (0.86, 0.53),
    ];

    let mut min_d = 10.0f32;
    for w in pts.windows(2) {
        let d = dist_to_segment(u, v, w[0].0, w[0].1, w[1].0, w[1].1);
        if d < min_d {
            min_d = d;
        }
    }

    // Soft cyan-emerald aura around pulse line
    let glow = (1.0 - min_d / 0.10).clamp(0.0, 1.0).powi(2);
    r += 0.04 * glow;
    g += 0.42 * glow;
    b += 0.38 * glow;

    // Sharp bright pulse core (gradient from emerald on left to cyan on right)
    if min_d < 0.036 {
        let t = ((u - 0.14) / 0.72).clamp(0.0, 1.0);
        r = 0.12 * (1.0 - t) + 0.18 * t;
        g = 0.90 * (1.0 - t) + 0.85 * t;
        b = 0.58 * (1.0 - t) + 0.98 * t;
    }

    // Glowing terminal dot on right tip
    let tip_d = ((u - 0.85).powi(2) + (v - 0.53).powi(2)).sqrt();
    if tip_d < 0.055 {
        r = 0.85;
        g = 1.0;
        b = 0.98;
    }

    [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0), 1.0]
}
