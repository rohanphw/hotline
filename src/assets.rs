//! Embedded icon set (24px grid, 2px rounded strokes). Rendered as masks and
//! tinted with the element's text color.

use std::borrow::Cow;

use gpui::{AssetSource, SharedString};

pub struct Assets;

macro_rules! stroke {
    ($body:literal) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"#,
            $body,
            "</svg>"
        )
    };
}

macro_rules! solid {
    ($body:literal) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="black">"#,
            $body,
            "</svg>"
        )
    };
}

mod extra;

fn icon(name: &str) -> Option<&'static str> {
    Some(match name {
        "search" => stroke!(r#"<circle cx="11" cy="11" r="7"/><path d="m20 20-3.6-3.6"/>"#),
        "send" => solid!(r#"<path d="M3.4 20.4 21.8 12.5a.55.55 0 0 0 0-1L3.4 3.6a.55.55 0 0 0-.75.66L4.9 11l9.1 1-9.1 1-2.25 6.74a.55.55 0 0 0 .75.66Z"/>"#),
        "bot-menu" => stroke!(r#"<path d="M4 6h16M4 12h16M4 18h16"/>"#),
        "keyboard" => stroke!(r#"<rect x="2" y="5" width="20" height="14" rx="3"/><path d="M6 9h.01M10 9h.01M14 9h.01M18 9h.01M6 12h.01M10 12h.01M14 12h.01M18 12h.01M9 15h6"/>"#),
        "attach" => stroke!(r#"<path d="m21 11.5-8.6 8.6a5.5 5.5 0 0 1-7.8-7.8l8.9-8.9a3.7 3.7 0 0 1 5.2 5.2l-8.9 8.9a1.85 1.85 0 0 1-2.6-2.6l8.2-8.2"/>"#),
        "check" => stroke!(r#"<path d="m5 12.5 4.5 4.5L19 7.5"/>"#),
        "checks" => stroke!(r#"<path d="m1.5 12.5 4.5 4.5 9.5-9.5"/><path d="m11.5 16 1 1 9.5-9.5"/>"#),
        "clock" => stroke!(r#"<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>"#),
        "alert" => stroke!(r#"<circle cx="12" cy="12" r="9"/><path d="M12 7.5v5"/><path d="M12 16.2v.3"/>"#),
        "pin" => solid!(r#"<path d="M14.6 2.6a1 1 0 0 1 1.4 0l5.4 5.4a1 1 0 0 1 0 1.4l-.9.9a1 1 0 0 1-1.1.2l-.8-.3-3.3 3.3.5 3a1 1 0 0 1-.3.9l-.9.9a1 1 0 0 1-1.4 0L9.6 14.7l-5.2 5.2a.7.7 0 0 1-1-1l5.200-5.2-3.6-3.6a1 1 0 0 1 0-1.400l.9-.9a1 1 0 0 1 .9-.3l3 .5 3.3-3.3-.3-.8a1 1 0 0 1 .2-1.100Z"/>"#),
        "mute" => stroke!(r#"<path d="M11 5 6.5 9H3v6h3.5L11 19Z"/><path d="m16 9.500 5 5"/><path d="m21 9.500-5 5"/>"#),
        "play" => solid!(r#"<path d="M8 5.200v13.600a.8.8 0 0 0 1.220.680l10.900-6.800a.8.8 0 0 0 0-1.360L9.220 4.520A.8.8 0 0 0 8 5.200Z"/>"#),
        "file" => stroke!(r#"<path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8Z"/><path d="M14 3v5h5"/>"#),
        "download" => stroke!(r#"<path d="M12 4v11"/><path d="m7 11 5 5 5-5"/><path d="M5 20h14"/>"#),
        "quote" => stroke!(r#"<path d="M3 6h6M3 12h12M3 18h18M14 5h1v2l-1 2M19 5h1v2l-1 2"/>"#),
        "reply" => stroke!(r#"<path d="m9 7-5 5 5 5"/><path d="M4 12h9a7 7 0 0 1 7 7"/>"#),
        "close" => stroke!(r#"<path d="m6 6 12 12"/><path d="M18 6 6 18"/>"#),
        "edit" => stroke!(r#"<path d="M4 20h4L19 9l-4-4L4 16Z"/><path d="m13.500 6.500 4 4"/>"#),
        "copy" => stroke!(r#"<rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15V6a2 2 0 0 1 2-2h9"/>"#),
        "trash" => stroke!(r#"<path d="M4 7h16"/><path d="M9 7V4h6v3"/><path d="M6 7l1 13h10l1-13"/>"#),
        "phone" => stroke!(r#"<path d="M5 4h4l2 5-2.500 1.500a11 11 0 0 0 5 5L15 13l5 2v4a2 2 0 0 1-2 2A16 16 0 0 1 3 6a2 2 0 0 1 2-2Z"/>"#),
        "mic" => stroke!(r#"<rect x="9" y="3" width="6" height="11" rx="3"/><path d="M5 11a7 7 0 0 0 14 0"/><path d="M12 18v3"/>"#),
        "music" => stroke!(r#"<path d="M9 18V5l11-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="17" cy="16" r="3"/>"#),
        "location" => stroke!(r#"<path d="M12 21s7-6.200 7-11.500a7 7 0 0 0-14 0C5 14.800 12 21 12 21Z"/><circle cx="12" cy="9.500" r="2.500"/>"#),
        "user" => stroke!(r#"<circle cx="12" cy="8" r="4"/><path d="M4 21a8 8 0 0 1 16 0"/>"#),
        "chevron-down" => stroke!(r#"<path d="m6 9 6 6 6-6"/>"#),
        "archive" => stroke!(r#"<rect x="3" y="4" width="18" height="5" rx="1"/><path d="M5 9v9a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V9"/><path d="M10 13h4"/>"#),
        "eye" => stroke!(r#"<path d="M2 12s3.600-7 10-7 10 7 10 7-3.600 7-10 7S2 12 2 12Z"/><circle cx="12" cy="12" r="3"/>"#),
        "forward" => stroke!(r#"<path d="m15 7 5 5-5 5"/><path d="M20 12h-9a7 7 0 0 0-7 7"/>"#),
        "megaphone" => stroke!(r#"<path d="M4 10v4a1 1 0 0 0 1 1h2l8 4V5L7 9H5a1 1 0 0 0-1 1Z"/><path d="M18.500 9a4 4 0 0 1 0 6"/>"#),
        "group" => stroke!(r#"<circle cx="9" cy="8" r="3.500"/><path d="M2.500 20a6.500 6.500 0 0 1 13 0"/><path d="M16 4.700a3.500 3.500 0 0 1 0 6.600"/><path d="M18 14.500a6.500 6.500 0 0 1 3.500 5.500"/>"#),
        "bot" => stroke!(r#"<rect x="4" y="8" width="16" height="12" rx="3"/><path d="M12 8V4"/><circle cx="9" cy="14" r="1"/><circle cx="15" cy="14" r="1"/>"#),
        "lock" => stroke!(r#"<rect x="5" y="11" width="14" height="10" rx="2"/><path d="M8 11V7a4 4 0 0 1 8 0v4"/>"#),
        "bolt" => solid!(r#"<path d="M13.600 2.200 4.300 13.400a.6.6 0 0 0 .46.980H11l-1.100 7.200a.4.4 0 0 0 .7.320l9.300-11.200a.6.6 0 0 0-.46-.980H13l1.300-7.200a.4.4 0 0 0-.7-.320Z"/>"#),
        "unread" => stroke!(r#"<path d="M4 6h16v11H9l-5 4Z"/><circle cx="19" cy="6" r="2.500" fill="black"/>"#),
        "chats" => solid!(r#"<path d="M12 3C6.480 3 2 6.800 2 11.500c0 2.500 1.280 4.740 3.300 6.290-.130 1.130-.600 2.330-1.500 3.210a.5.5 0 0 0 .380.850c2.050-.100 3.720-.850 4.900-1.650.920.200 1.900.300 2.920.300 5.520 0 10-3.800 10-8.500S17.520 3 12 3Z"/>"#),
        "settings" => stroke!(r#"<path d="M4 7h9"/><path d="M17 7h3"/><circle cx="15" cy="7" r="2"/><path d="M4 12h3"/><path d="M11 12h9"/><circle cx="9" cy="12" r="2"/><path d="M4 17h9"/><path d="M17 17h3"/><circle cx="15" cy="17" r="2"/>"#),
        "chevron-right" => stroke!(r#"<path d="m9 6 6 6-6 6"/>"#),
        "chevron-left" => stroke!(r#"<path d="m15 6-6 6 6 6"/>"#),
        "bell" => stroke!(r#"<path d="M6 16V11a6 6 0 0 1 12 0v5l1.500 2h-15Z"/><path d="M10 20a2 2 0 0 0 4 0"/>"#),
        "shield" => stroke!(r#"<path d="M12 3 5 6v5c0 4.500 3 8.300 7 10 4-1.700 7-5.500 7-10V6Z"/>"#),
        "devices" => stroke!(r#"<rect x="3" y="5" width="13" height="10" rx="2"/><path d="M2 19h12"/><rect x="17" y="9" width="5" height="10" rx="1.500"/>"#),
        "storage" => stroke!(r#"<ellipse cx="12" cy="6" rx="8" ry="3"/><path d="M4 6v6c0 1.660 3.580 3 8 3s8-1.340 8-3V6"/><path d="M4 12v6c0 1.660 3.580 3 8 3s8-1.340 8-3v-6"/>"#),
        "gear" => stroke!(r#"<circle cx="12" cy="12" r="3"/><path d="M12 2.500v3"/><path d="M12 18.500v3"/><path d="m5.300 5.300 2.100 2.100"/><path d="m16.600 16.600 2.100 2.100"/><path d="M2.500 12h3"/><path d="M18.500 12h3"/><path d="m5.300 18.700 2.100-2.100"/><path d="m16.600 7.400 2.100-2.100"/>"#),
        "camera" => stroke!(r#"<path d="M4 8h3l1.500-2.500h7L17 8h3a1 1 0 0 1 1 1v9a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V9a1 1 0 0 1 1-1Z"/><circle cx="12" cy="13" r="3.500"/>"#),
        "logout" => stroke!(r#"<path d="M14 4h4a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2h-4"/><path d="M10 8 6 12l4 4"/><path d="M6 12h10"/>"#),
        "plus" => stroke!(r#"<path d="M12 5v14"/><path d="M5 12h14"/>"#),
        "minus" => stroke!(r#"<path d="M5 12h14"/>"#),
        "more" => solid!(r#"<circle cx="5" cy="12" r="1.800"/><circle cx="12" cy="12" r="1.800"/><circle cx="19" cy="12" r="1.800"/>"#),
        "link" => stroke!(r#"<path d="M10 14a4 4 0 0 0 5.660 0l3-3a4 4 0 0 0-5.660-5.660l-1 1"/><path d="M14 10a4 4 0 0 0-5.660 0l-3 3a4 4 0 0 0 5.660 5.660l1-1"/>"#),
        "info" => stroke!(r#"<circle cx="12" cy="12" r="9"/><path d="M12 11v5.500"/><path d="M12 7.500v.300"/>"#),
        "at" => stroke!(r#"<circle cx="12" cy="12" r="3.500"/><path d="M15.500 8.500v5a2.500 2.500 0 0 0 5 0V12a8.500 8.500 0 1 0-3.300 6.700"/>"#),
        "user-add" => stroke!(r#"<circle cx="9.500" cy="8" r="4"/><path d="M2 21a7.500 7.500 0 0 1 14 -3.500"/><path d="M19 12v6"/><path d="M16 15h6"/>"#),
        "user-remove" => stroke!(r#"<circle cx="9.500" cy="8" r="4"/><path d="M2 21a7.500 7.500 0 0 1 14 -3.500"/><path d="M16 15h6"/>"#),
        "ban" => stroke!(r#"<circle cx="12" cy="12" r="9"/><path d="m5.700 5.700 12.600 12.600"/>"#),
        "crown" => stroke!(r#"<path d="m3 8 4.500 4L12 5l4.500 7L21 8l-2 10H5Z"/>"#),
        "share" => stroke!(r#"<path d="M12 15V4"/><path d="m7.500 8 4.500-4.500L16.500 8"/><path d="M5 13v5a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2v-5"/>"#),
        "globe" => stroke!(r#"<circle cx="12" cy="12" r="9"/><path d="M3 12h18"/><path d="M12 3c2.800 3 2.800 15 0 18"/><path d="M12 3c-2.800 3-2.800 15 0 18"/>"#),
        "timer" => stroke!(r#"<circle cx="12" cy="13" r="8"/><path d="M12 9v4l2.500 2"/><path d="M9.500 2.500h5"/>"#),
        "key" => stroke!(r#"<circle cx="8" cy="15" r="4"/><path d="m11 12 9-9"/><path d="m16 7 3 3"/>"#),
        "image" => stroke!(r#"<rect x="3" y="5" width="18" height="14" rx="2"/><circle cx="9" cy="10" r="1.800"/><path d="m4 18 5.500-5 4 3.500 2.500-2 4 3.500"/>"#),
        "comment" => stroke!(r#"<path d="M4 5h16v11H10l-5 4v-4H4Z"/>"#),
        "video" => stroke!(r#"<rect x="3" y="6" width="12" height="12" rx="3"/><path d="m15 10.500 5.500-3v9l-5.500-3"/>"#),
        "pause" => solid!(r#"<rect x="6.500" y="5" width="4" height="14" rx="1.500"/><rect x="13.500" y="5" width="4" height="14" rx="1.500"/>"#),
        "refresh" => stroke!(r#"<path d="M20 12a8 8 0 1 1-2.340-5.660"/><path d="M20 4v4h-4"/>"#),
        "folder" => solid!(r#"<path d="M4.500 4A2.500 2.500 0 0 0 2 6.500v11A2.500 2.500 0 0 0 4.500 20h15a2.500 2.500 0 0 0 2.500-2.500v-8A2.500 2.500 0 0 0 19.500 7h-6.670a1 1 0 0 1-.700-.290l-1.500-1.500A2.500 2.500 0 0 0 8.830 4Z"/>"#),
        "star" => solid!(r#"<path d="M12 2.600c.400 0 .760.230.930.600l2.380 5.080 5.480.700a1.020 1.020 0 0 1 .570 1.750l-4.040 3.830 1.040 5.530a1.020 1.020 0 0 1-1.500 1.080L12 18.500l-4.860 2.670a1.020 1.020 0 0 1-1.500-1.080l1.040-5.530-4.040-3.830a1.020 1.020 0 0 1 .570-1.750l5.480-.700L11.070 3.200c.170-.370.530-.600.930-.600Z"/>"#),
        "verified" => solid!(r#"<path d="M9.541 2.824A2.463 2.463 0 0 1 14.459 2.824A2.463 2.463 0 0 1 18.718 5.282A2.463 2.463 0 0 1 21.176 9.541A2.463 2.463 0 0 1 21.176 14.459A2.463 2.463 0 0 1 18.718 18.718A2.463 2.463 0 0 1 14.459 21.176A2.463 2.463 0 0 1 9.541 21.176A2.463 2.463 0 0 1 5.282 18.718A2.463 2.463 0 0 1 2.824 14.459A2.463 2.463 0 0 1 2.824 9.541A2.463 2.463 0 0 1 5.282 5.282A2.463 2.463 0 0 1 9.541 2.824Z"/>"#),
        "verified-check" => r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="3" stroke-linecap="round" stroke-linejoin="round"><path d="M7.4 12.3 10.5 15.4 16.7 8.6"/></svg>"#,
        "text" => stroke!(r#"<path d="M4 7V5h12v2"/><path d="M10 5v14"/><path d="M7.500 19h5"/><path d="M15 14h6"/><path d="M18 14v5"/>"#),
        "video-off" => stroke!(r#"<path d="M15.500 13.500V9a3 3 0 0 0-3-3H9"/><path d="M5 6.200A3 3 0 0 0 2.500 9v6a3 3 0 0 0 3 3h7a3 3 0 0 0 2.700-1.700"/><path d="m15.500 10.500 5-3v9l-3.200-1.900"/><path d="m3 3 18 18"/>"#),
        "mic-off" => stroke!(r#"<path d="M9 9v2a3 3 0 0 0 5.100 2.100"/><path d="M15 9.500V6a3 3 0 0 0-5.700-1.300"/><path d="M5 11a7 7 0 0 0 11.300 5.500"/><path d="M19 11a7 7 0 0 1-.400 2.300"/><path d="M12 18v3"/><path d="m3 3 18 18"/>"#),
        "hangup" => solid!(r#"<path d="M12 8.500c-3.700 0-7.050 1.050-9.300 2.900a2.100 2.100 0 0 0-.700 1.950l.300 1.800a1.400 1.400 0 0 0 1.800 1.100l3.100-.950a1.400 1.400 0 0 0 1-1.250l.150-1.900a12.500 12.500 0 0 1 7.300 0l.150 1.900a1.400 1.400 0 0 0 1 1.250l3.100.950a1.400 1.400 0 0 0 1.800-1.100l.300-1.800a2.100 2.100 0 0 0-.700-1.950C19.050 9.550 15.700 8.500 12 8.500Z"/>"#),
        _ => return extra::icon(name),
    })
}

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        if path == "images/logo.png" {
            return Ok(Some(Cow::Borrowed(include_bytes!("../assets/logo.png"))));
        }
        let name = path.strip_prefix("icons/").and_then(|p| p.strip_suffix(".svg"));
        Ok(name.and_then(icon).map(|svg| Cow::Borrowed(svg.as_bytes())))
    }

    fn list(&self, _path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

#[test]
fn pinned_list_icon_is_embedded() {
    let svg = Assets.load("icons/pin-list.svg").unwrap().unwrap();
    assert!(svg.starts_with(b"<svg") && svg.ends_with(b"</svg>"));
    assert!(Assets.load("icons/no-such-icon.svg").unwrap().is_none());
}

#[test]
fn verified_seal_and_check_are_separate_masks() {
    let seal = Assets.load("icons/verified.svg").unwrap().unwrap();
    let check = Assets.load("icons/verified-check.svg").unwrap().unwrap();
    assert!(seal.starts_with(b"<svg") && seal.ends_with(b"</svg>"));
    assert!(check.starts_with(b"<svg") && check.ends_with(b"</svg>"));
    assert_ne!(seal.as_ref(), check.as_ref());
}

#[test]
fn in_app_logo_has_transparent_background_and_clean_edges() {
    let bytes = Assets.load("images/logo.png").unwrap().unwrap();
    let logo = image::load_from_memory(&bytes).unwrap().into_rgba8();
    for x in [0, logo.width() - 1] {
        for y in [0, logo.height() - 1] {
            assert_eq!(logo.get_pixel(x, y)[3], 0);
        }
    }
    assert!(logo.pixels().any(|p| p.0 == [255; 4]));
    assert!(logo.pixels().any(|p| matches!(p.0, [255, 255, 255, 32..=223])));
    assert!(logo.pixels().all(|p| {
        let [r, g, b, a] = p.0;
        a == 0 || (r == g && g == b)
    }));
}
