#![no_main]

//! XML engine responses: `src/engine/xml.rs` `parse`.
//!
//! Feeds come from third parties, and the tree is later walked recursively, so
//! the walks must survive whatever the parser accepts.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(document) = rustxng::engine::xml::parse(&String::from_utf8_lossy(data)) else {
        return;
    };
    for root in &document.roots {
        let _ = root.full_text();
        let _ = root.descendants();
    }
});
