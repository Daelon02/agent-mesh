//! Embedded brand assets and the monochrome 24-unit interface set.
use iced::widget::svg;
use std::sync::OnceLock;

const MARK: &[u8] = include_bytes!("../assets/app-icon.svg");
const WINDOW: &[u8] = include_bytes!("../assets/app-icon-64.png");

pub fn window_icon() -> Option<iced::window::Icon> {
    let image = image::load_from_memory_with_format(WINDOW, image::ImageFormat::Png)
        .ok()?
        .into_rgba8();
    let (width, height) = image.dimensions();
    iced::window::icon::from_rgba(image.into_raw(), width, height).ok()
}

mod vector;
pub use vector::Asset;

pub fn mark() -> &'static Asset {
    static MARK_ASSET: OnceLock<Asset> = OnceLock::new();
    MARK_ASSET.get_or_init(|| Asset::new(MARK))
}

// Each match arm owns a single handle and its parsed vector paths.
macro_rules! icons {
    ($($name:ident => $file:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Icon { $($name),+ }

        impl Icon {
            #[cfg(test)]
            const ALL: &'static [Self] = &[$(Self::$name),+];

            fn bytes(self) -> &'static [u8] {
                match self {
                    $(Self::$name => include_bytes!(concat!("../assets/icons/", $file, ".svg")),)+
                }
            }

            pub fn asset(self) -> &'static Asset {
                match self {
                    $(Self::$name => {
                        static ASSET: OnceLock<Asset> = OnceLock::new();
                        ASSET.get_or_init(|| Asset::new(self.bytes()))
                    },)+
                }
            }
        }
    };
}

icons! {
    Chat => "chat",
    Inbox => "inbox",
    Graph => "graph",
    Plugins => "plugins",
    Knowledge => "knowledge",
    ApiKey => "api-key",
    Palette => "palette",
    Remote => "remote",
    Database => "database",
    Routing => "routing",
    Logs => "logs",
    Settings => "settings",
    Split => "split",
    Inspector => "inspector",
    Import => "import",
    Search => "search",
    Folder => "folder",
    Pin => "pin",
    Copy => "copy",
    Down => "down",
    Right => "right",
    Plus => "plus",
    Check => "check",
    Send => "send",
    Stop => "stop",
    Close => "close",
    More => "more",
    Account => "account",
    Refresh => "refresh",
}

#[cfg(test)]
mod tests {
    use super::*;
    use resvg::{tiny_skia, usvg};
    use std::{collections::HashSet, io::Cursor};

    #[test]
    fn window_and_shortcut_icons_decode() -> Result<(), Box<dyn std::error::Error>> {
        assert!(window_icon().is_some());
        let window = image::load_from_memory(WINDOW)?.into_rgba8();
        assert_eq!(window.dimensions(), (64, 64));
        let touch = image::load_from_memory(include_bytes!("../assets/app-icon-180.png"))?;
        assert_eq!((touch.width(), touch.height()), (180, 180));
        let ico = ico::IconDir::read(Cursor::new(include_bytes!("../assets/agent-mesh.ico")))?;
        let sizes = [16, 24, 32, 48, 64, 128, 256];
        assert_eq!(ico.entries().len(), sizes.len());
        for (entry, size) in ico.entries().iter().zip(sizes) {
            let frame = entry.decode()?;
            assert_eq!((frame.width(), frame.height()), (size, size));
            if size == 64 {
                assert_eq!(frame.rgba_data(), window.as_raw());
            }
            // Even the smallest frame must retain the mint network and amber core.
            let pixels = frame.rgba_data().as_chunks::<4>().0;
            assert!(pixels
                .iter()
                .any(|p| p[1] > 170 && p[2] > 150 && p[0] < 135));
            let center = pixels[((size * size + size) / 2) as usize];
            assert!(center[0] > 210 && center[1] > 140 && center[2] < 135);
        }
        Ok(())
    }

    #[test]
    fn all_vectors_are_distinct_visible_and_cached() -> Result<(), Box<dyn std::error::Error>> {
        let options = usvg::Options::default();
        let brand = usvg::Tree::from_data(MARK, &options)?;
        assert_eq!(brand.size().width(), 256.);
        assert!(std::ptr::eq(mark(), mark()));
        assert!(!mark().paths.is_empty());
        let mut ids = HashSet::new();
        for &kind in Icon::ALL {
            let handle = kind.asset();
            assert!(!handle.paths.is_empty(), "empty vector {kind:?}");
            assert!(ids.insert(handle.id()), "duplicate {kind:?}");
            assert!(std::ptr::eq(handle, kind.asset()));
            let tree = usvg::Tree::from_data(kind.bytes(), &options)?;
            assert_eq!((tree.size().width(), tree.size().height()), (24., 24.));
            let mut pixmap = tiny_skia::Pixmap::new(18, 18).ok_or("icon raster")?;
            resvg::render(
                &tree,
                tiny_skia::Transform::from_scale(0.75, 0.75),
                &mut pixmap.as_mut(),
            );
            assert!(
                pixmap
                    .pixels()
                    .iter()
                    .filter(|pixel| pixel.alpha() > 80)
                    .count()
                    > 10,
                "empty {kind:?}"
            );
        }
        Ok(())
    }
}
