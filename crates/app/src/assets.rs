pub struct Asset {
    pub path: &'static str,
    pub kind: &'static str,
    pub packed: bool,
    pub lasting: bool,
    pub bytes: &'static [u8],
}

const HTML: &str = "text/html; charset=utf-8";
const CODE: &str = "text/javascript; charset=utf-8";
const FONT: &str = "font/woff2";
pub const VERSION: &str = include_str!("../dist/version");
const ASSETS_MAX: usize = 16;

impl Asset {
    pub fn is_script(&self) -> bool {
        assert!(!self.kind.is_empty());
        assert!(self.path.starts_with('/'));
        self.kind == CODE
    }
}

static ASSETS: [Asset; 9] = [
    Asset {
        path: "/",
        kind: HTML,
        packed: true,
        lasting: false,
        bytes: include_bytes!("../dist/index.html.gz"),
    },
    Asset {
        path: "/app.js",
        kind: CODE,
        packed: true,
        lasting: false,
        bytes: include_bytes!("../dist/app.js.gz"),
    },
    Asset {
        path: "/shared.js",
        kind: CODE,
        packed: true,
        lasting: false,
        bytes: include_bytes!("../dist/shared.js.gz"),
    },
    Asset {
        path: "/rest.js",
        kind: CODE,
        packed: true,
        lasting: false,
        bytes: include_bytes!("../dist/rest.js.gz"),
    },
    Asset {
        path: "/plate.woff2",
        kind: FONT,
        packed: false,
        lasting: true,
        bytes: include_bytes!("../dist/plate.woff2"),
    },
    Asset {
        path: "/read.woff2",
        kind: FONT,
        packed: false,
        lasting: true,
        bytes: include_bytes!("../dist/read.woff2"),
    },
    Asset {
        path: "/icon.svg",
        kind: "image/svg+xml",
        packed: false,
        lasting: true,
        bytes: include_bytes!("../dist/icon.svg"),
    },
    Asset {
        path: "/icon.png",
        kind: "image/png",
        packed: false,
        lasting: true,
        bytes: include_bytes!("../dist/icon.png"),
    },
    Asset {
        path: "/app.webmanifest",
        kind: "application/manifest+json",
        packed: false,
        lasting: false,
        bytes: include_bytes!("../dist/app.webmanifest"),
    },
];
const _: () = assert!(ASSETS.len() <= ASSETS_MAX);
const _: () = assert!(VERSION.len() == 16);

pub fn find(path: &str) -> Option<&'static Asset> {
    assert!(path.starts_with('/'));
    let found = ASSETS.iter().find(|asset| asset.path == path)?;
    assert!(!found.bytes.is_empty());
    assert!(!found.kind.is_empty());
    Some(found)
}
