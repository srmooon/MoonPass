// Desenho da lua (crescente) em RGBA, usado no icone da bandeja e no .ico do executavel.
// Mesmo arquivo e incluido pelo build.rs, por isso nao depende de nada alem da std.

#[derive(Clone, Copy)]
pub enum MoonColor {
    /// Desligado: lua cinza.
    Off,
    /// Passando pela lua (VPN ligada): lua dourada.
    On,
    /// Liberado (live conectada, VPN desligada): lua azul-clara.
    Passed,
    /// Erro: lua vermelha.
    Error,
}

fn rgb(color: MoonColor) -> (f32, f32, f32) {
    match color {
        MoonColor::Off => (150.0, 156.0, 168.0),
        MoonColor::On => (255.0, 204.0, 77.0),
        MoonColor::Passed => (140.0, 200.0, 255.0),
        MoonColor::Error => (240.0, 80.0, 80.0),
    }
}

/// Lua crescente com contorno suave (antialias por supersampling 4x4).
pub fn moon_rgba(size: u32, color: MoonColor) -> Vec<u8> {
    let (r, g, b) = rgb(color);
    let s = size as f32;
    let cx = s * 0.5;
    let cy = s * 0.5;
    let radius = s * 0.46;
    // Disco que "come" a lua, deslocado para cima-direita.
    let bx = cx + s * 0.22;
    let by = cy - s * 0.16;
    let bradius = s * 0.40;
    let mut out = vec![0u8; (size * size * 4) as usize];
    const SS: u32 = 4;
    for y in 0..size {
        for x in 0..size {
            let mut cover = 0u32;
            for sy in 0..SS {
                for sx in 0..SS {
                    let px = x as f32 + (sx as f32 + 0.5) / SS as f32;
                    let py = y as f32 + (sy as f32 + 0.5) / SS as f32;
                    let in_moon = (px - cx).powi(2) + (py - cy).powi(2) <= radius * radius;
                    let in_bite = (px - bx).powi(2) + (py - by).powi(2) <= bradius * bradius;
                    if in_moon && !in_bite {
                        cover += 1;
                    }
                }
            }
            if cover > 0 {
                let a = cover as f32 / (SS * SS) as f32;
                // Leve sombreado: mais claro na borda de fora.
                let px = x as f32 + 0.5;
                let py = y as f32 + 0.5;
                let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() / radius;
                let shade = 0.82 + 0.18 * d.min(1.0);
                let i = ((y * size + x) * 4) as usize;
                out[i] = (r * shade).min(255.0) as u8;
                out[i + 1] = (g * shade).min(255.0) as u8;
                out[i + 2] = (b * shade).min(255.0) as u8;
                out[i + 3] = (a * 255.0) as u8;
            }
        }
    }
    out
}
