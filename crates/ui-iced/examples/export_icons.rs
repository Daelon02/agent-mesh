//! Regenerate the checked-in OS assets with `cargo run -p ui-iced --example export_icons`.
//! Keep the SVG as the only source of geometry and colors.
use ico::{IconDir, IconDirEntry, IconImage, ResourceType};
use resvg::{tiny_skia, usvg};
use std::{fs, io, path::Path};

fn render(tree: &usvg::Tree, size: u32) -> io::Result<IconImage> {
    // Downsample premultiplied pixels for even coverage at small taskbar sizes.
    let side = size * 4;
    let mut pixmap =
        tiny_skia::Pixmap::new(side, side).ok_or_else(|| io::Error::other("Invalid icon size"))?;
    let scale = side as f32 / tree.size().width();
    resvg::render(
        tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let rgba = image::RgbaImage::from_raw(side, side, pixmap.take())
        .ok_or_else(|| io::Error::other("Invalid SVG raster"))?;
    let mut frame =
        image::imageops::resize(&rgba, size, size, image::imageops::FilterType::Lanczos3);
    for pixel in frame.pixels_mut() {
        let alpha = u32::from(pixel[3]);
        if alpha != 0 {
            for channel in &mut pixel.0[..3] {
                *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    Ok(IconImage::from_rgba_data(size, size, frame.into_raw()))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    let tree = usvg::Tree::from_data(
        include_bytes!("../assets/app-icon.svg"),
        &usvg::Options::default(),
    )?;
    let mut icon = IconDir::new(ResourceType::Icon);
    for size in [16, 24, 32, 48, 64, 128, 256] {
        let frame = render(&tree, size)?;
        if size == 64 {
            frame.write_png(fs::File::create(assets.join("app-icon-64.png"))?)?;
        }
        icon.add_entry(IconDirEntry::encode(&frame)?);
    }
    icon.write(fs::File::create(assets.join("agent-mesh.ico"))?)?;
    render(&tree, 180)?.write_png(fs::File::create(assets.join("app-icon-180.png"))?)?;
    Ok(())
}
