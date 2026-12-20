//! More icons, in the same style as the core set (24px grid, 2px strokes).

pub(super) fn icon(name: &str) -> Option<&'static str> {
    Some(match name {
        "block" => stroke!(r#"<circle cx="12" cy="12" r="9"/><path d="m5.700 5.700 12.600 12.600"/>"#),
        "chevron-up" => stroke!(r#"<path d="m6 15 6-6 6 6"/>"#),
        "sticker" => stroke!(r#"<path d="M14.500 3H7a4 4 0 0 0-4 4v10a4 4 0 0 0 4 4h10a4 4 0 0 0 4-4V9.500Z"/><path d="M14.500 3v3.500a3 3 0 0 0 3 3H21"/><path d="M8.500 14a4 4 0 0 0 7 0"/><path d="M9 10.200v.300"/>"#),
        _ => return None,
    })
}
