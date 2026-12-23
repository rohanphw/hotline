//! More icons, in the same style as the core set (24px grid, 2px strokes).

pub(super) fn icon(name: &str) -> Option<&'static str> {
    Some(match name {
        "block" => stroke!(r#"<circle cx="12" cy="12" r="9"/><path d="m5.700 5.700 12.600 12.600"/>"#),
        "pin-list" => stroke!(r#"<circle cx="6" cy="7.500" r="3"/><path d="M6 10.500V19"/><path d="M13 6h8"/><path d="M13 12h8"/><path d="M13 18h8"/>"#),
        "chevron-up" => stroke!(r#"<path d="m6 15 6-6 6 6"/>"#),
        "screen-share" => stroke!(r#"<rect x="3" y="4" width="18" height="13" rx="2.5"/><path d="M8.5 21h7"/><path d="M12 17v4"/><path d="m9 10.5 3-3 3 3"/><path d="M12 8v5.5"/>"#),
        "sticker" => stroke!(r#"<path d="M14.500 3H7a4 4 0 0 0-4 4v10a4 4 0 0 0 4 4h10a4 4 0 0 0 4-4V9.500Z"/><path d="M14.500 3v3.500a3 3 0 0 0 3 3H21"/><path d="M8.500 14a4 4 0 0 0 7 0"/><path d="M9 10.200v.300"/>"#),
        "heart" => stroke!(r#"<path d="M19 14c1.490-1.460 3-3.210 3-5.500A5.500 5.500 0 0 0 16.500 3c-1.760 0-3 .500-4.500 2-1.500-1.500-2.740-2-4.500-2A5.500 5.500 0 0 0 2 8.500c0 2.300 1.500 4.050 3 5.500l7 7Z"/>"#),
        _ => return None,
    })
}
