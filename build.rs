// Gera o icone .ico da lua e embute icone + manifesto (pede administrador) no .exe.
use std::{env, fs, path::PathBuf};

#[allow(dead_code)]
mod icons {
    include!("src/icons.rs");
}

/// ICO com imagens BMP 32 bits (BGRA, de baixo pra cima, com mascara AND).
fn ico(sizes: &[u32]) -> Vec<u8> {
    let mut images = Vec::new();
    for &size in sizes {
        let rgba = icons::moon_rgba(size, icons::MoonColor::On);
        let mut img = Vec::new();
        // BITMAPINFOHEADER
        img.extend_from_slice(&40u32.to_le_bytes());
        img.extend_from_slice(&(size as i32).to_le_bytes());
        img.extend_from_slice(&((size * 2) as i32).to_le_bytes());
        img.extend_from_slice(&1u16.to_le_bytes());
        img.extend_from_slice(&32u16.to_le_bytes());
        img.extend_from_slice(&0u32.to_le_bytes());
        img.extend_from_slice(&0u32.to_le_bytes());
        img.extend_from_slice(&[0u8; 16]);
        for y in (0..size).rev() {
            for x in 0..size {
                let i = ((y * size + x) * 4) as usize;
                img.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
            }
        }
        let row = ((size + 31) / 32) * 4;
        img.extend(std::iter::repeat(0u8).take((row * size) as usize));
        images.push((size, img));
    }
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len() as u32;
    for (size, img) in &images {
        let dim = if *size >= 256 { 0u8 } else { *size as u8 };
        out.extend_from_slice(&[dim, dim, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(img.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += img.len() as u32;
    }
    for (_, img) in &images {
        out.extend_from_slice(img);
    }
    out
}

fn main() {
    println!("cargo:rerun-if-changed=src/icons.rs");
    println!("cargo:rerun-if-changed=moonpass.manifest");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let ico_path = out.join("moonpass.ico");
    fs::write(&ico_path, ico(&[16, 24, 32, 48, 64, 256])).unwrap();
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("moonpass.manifest");
    let rc = format!(
        "1 ICON \"{}\"\n1 24 \"{}\"\n",
        ico_path.display().to_string().replace('\\', "\\\\"),
        manifest.display().to_string().replace('\\', "\\\\")
    );
    let rc_path = out.join("moonpass.rc");
    fs::write(&rc_path, rc).unwrap();
    embed_resource::compile(&rc_path, embed_resource::NONE);
}
