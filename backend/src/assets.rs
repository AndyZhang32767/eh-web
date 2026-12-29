use std::sync::OnceLock;

pub(super) struct Asset {
    name: &'static str,
    pub(super) mime: &'static str,
    pub(super) etag: &'static str,
    data: &'static [u8],
    unpacked: Option<OnceLock<Vec<u8>>>,
}

impl Asset {
    const fn new(
        name: &'static str,
        mime: &'static str,
        etag: &'static str,
        data: &'static [u8],
        packed: bool,
    ) -> Self {
        Self {
            name,
            mime,
            etag,
            data,
            unpacked: if packed { Some(OnceLock::new()) } else { None },
        }
    }

    pub(super) fn gzip_bytes(&'static self) -> Option<&'static [u8]> {
        self.unpacked.as_ref().map(|_| self.data)
    }

    pub(super) fn bytes(&'static self) -> &'static [u8] {
        match &self.unpacked {
            Some(bytes) => bytes.get_or_init(|| {
                // Packed assets carry a 10-byte RFC 1952 gzip header and 8-byte trailer around raw deflate.
                let inner = &self.data[10..self.data.len() - 8];
                miniz_oxide::inflate::decompress_to_vec(inner).expect("embedded asset")
            }),
            None => self.data,
        }
    }
}

include!(concat!(env!("OUT_DIR"), "/assets.rs"));

pub(super) fn get(name: &str) -> Option<&'static Asset> {
    let normalized;
    let key = if name.contains('\\') {
        normalized = name.replace('\\', "/");
        &normalized
    } else {
        name
    };
    FILES
        .binary_search_by_key(&key, |file| file.name)
        .ok()
        .map(|i| &FILES[i])
}

#[test]
fn embedded_assets_match_sources_and_reuse_buffers() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../public");
    for asset in &FILES {
        let first = get(asset.name).unwrap().bytes();
        assert_eq!(first, std::fs::read(root.join(asset.name)).unwrap());
        assert!(std::ptr::eq(first, asset.bytes()));
    }
    assert!(get("missing-file").is_none());
}
