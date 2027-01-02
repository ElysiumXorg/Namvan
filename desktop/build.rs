// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

fn main() {
    // Tauri requires an RGBA PNG even for an unbundled Unix build. Keep the
    // small pixel mark in source form, alongside the other generated assets.
    let mut pixels = Vec::new();
    for y in 0..64i32 {
        for x in 0..64i32 {
            let mark = (14..50).contains(&y)
                && ((15..23).contains(&x) || (41..49).contains(&x) || (x - y).abs() < 6);
            pixels.extend(if mark {
                [174u8, 236, 201, 255]
            } else {
                [25, 35, 33, 255]
            });
        }
    }
    std::fs::create_dir_all("gen").unwrap();
    let mut encoder = png::Encoder::new(std::fs::File::create("gen/icon.png").unwrap(), 64, 64);
    encoder.set_color(png::ColorType::Rgba);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&pixels)
        .unwrap();
    tauri_build::build()
}
