//! Bookkeeping for playing a file while it downloads: which bytes of it are
//! on disk, which part to ask Telegram for next, and what the player is told
//! about the file. No system calls here; the resource loader and the UI use
//! these.

/// Byte ranges of a file that are on disk, sorted and never overlapping or
/// touching (neighbours are merged).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ranges {
    spans: Vec<(i64, i64)>,
}

impl Ranges {
    pub fn new() -> Self {
        Ranges { spans: Vec::new() }
    }

    /// Note that `start..end` is on disk.
    pub fn insert(&mut self, start: i64, end: i64) {
        if end <= start {
            return;
        }
        let (mut start, mut end) = (start, end);
        // Everything that overlaps or touches the new span merges into it.
        let first = self.spans.partition_point(|span| span.1 < start);
        let mut last = first;
        while last < self.spans.len() && self.spans[last].0 <= end {
            start = start.min(self.spans[last].0);
            end = end.max(self.spans[last].1);
            last += 1;
        }
        self.spans.splice(first..last, [(start, end)]);
    }

    /// End of the stretch on disk that starts at or before `offset` and
    /// covers it; `offset` itself when that byte is missing.
    pub fn end_from(&self, offset: i64) -> i64 {
        let at = self.spans.partition_point(|span| span.1 <= offset);
        match self.spans.get(at) {
            Some(&(start, end)) if start <= offset => end,
            _ => offset,
        }
    }

    pub fn contains(&self, start: i64, end: i64) -> bool {
        end <= start || self.end_from(start) >= end
    }

    #[cfg(test)]
    pub fn spans(&self) -> &[(i64, i64)] {
        &self.spans
    }

    #[cfg(test)]
    pub fn clear(&mut self) {
        self.spans.clear();
    }
}

/// How far past the point being downloaded a wanted byte may lie and still
/// count as "on its way" rather than needing a download of its own.
pub const LOOKAHEAD: i64 = 1 << 20;

/// Where to point the download so the bytes at `wanted` arrive, or None to
/// leave it as it is: they are on disk already, or the running download
/// (from `active`) is about to reach them.
pub fn next_download(ranges: &Ranges, active: Option<i64>, wanted: i64, total: i64) -> Option<i64> {
    if total > 0 && wanted >= total {
        return None;
    }
    if ranges.end_from(wanted) > wanted {
        return None;
    }
    if let Some(active) = active {
        // The download works forward from `active`; where it has got to is
        // the end of what is on disk from there.
        let frontier = ranges.end_from(active);
        if wanted >= active && wanted <= frontier + LOOKAHEAD {
            return None;
        }
    }
    Some(wanted)
}

/// What one request from the player should get now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Serve {
    /// Hand over bytes `start..end` (more may follow).
    Data { start: i64, end: i64 },
    /// All that was asked for has been handed over.
    Done,
    /// The next byte isn't on disk yet.
    Wait,
}

/// The largest piece handed over in one go.
pub const CHUNK: i64 = 512 * 1024;

/// For a request that wants bytes up to `end` and has been given everything
/// before `current`: what to do, given what is on disk (`complete` means
/// the whole file is).
pub fn serve(ranges: &Ranges, complete: bool, total: i64, current: i64, end: i64) -> Serve {
    let end = if total > 0 { end.min(total) } else { end };
    if current >= end {
        return Serve::Done;
    }
    let available = if complete { end } else { ranges.end_from(current).min(end) };
    if available <= current {
        return Serve::Wait;
    }
    Serve::Data { start: current, end: available.min(current + CHUNK) }
}

/// The type the player is told the file has, from its first bytes: the
/// QuickTime brand for .mov files, MPEG-4 for anything else.
pub fn content_type(head: &[u8]) -> &'static str {
    if head.len() >= 12 && &head[4..8] == b"ftyp" && &head[8..12] == b"qt  " {
        "com.apple.quicktime-movie"
    } else {
        "public.mpeg-4"
    }
}

/// The address the player opens a streamed file by. The scheme is one the
/// system does not know, so every read comes to the resource loader.
pub fn stream_url(file_id: i32) -> String {
    format!("hotline-stream://file/{file_id}.mp4")
}

#[cfg(test)]
pub fn file_of_url(url: &str) -> Option<i32> {
    url.strip_prefix("hotline-stream://file/")?.strip_suffix(".mp4")?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranges(spans: &[(i64, i64)]) -> Ranges {
        let mut ranges = Ranges::new();
        for (start, end) in spans {
            ranges.insert(*start, *end);
        }
        ranges
    }

    #[test]
    fn ranges_merge_when_they_overlap_or_touch() {
        let mut r = ranges(&[(0, 10), (20, 30)]);
        assert_eq!(r.spans(), &[(0, 10), (20, 30)]);
        r.insert(10, 15);
        assert_eq!(r.spans(), &[(0, 15), (20, 30)]);
        r.insert(14, 21);
        assert_eq!(r.spans(), &[(0, 30)]);
        r.insert(50, 60);
        r.insert(40, 45);
        assert_eq!(r.spans(), &[(0, 30), (40, 45), (50, 60)]);
        // One span swallowing several.
        r.insert(35, 70);
        assert_eq!(r.spans(), &[(0, 30), (35, 70)]);
        // Empty and backwards spans are ignored; repeats change nothing.
        r.insert(5, 5);
        r.insert(9, 3);
        r.insert(0, 30);
        assert_eq!(r.spans(), &[(0, 30), (35, 70)]);
        r.clear();
        assert!(r.spans().is_empty());
    }

    #[test]
    fn what_is_on_disk_from_an_offset() {
        let r = ranges(&[(0, 100), (300, 400)]);
        assert_eq!(r.end_from(0), 100);
        assert_eq!(r.end_from(99), 100);
        assert_eq!(r.end_from(100), 100);
        assert_eq!(r.end_from(150), 150);
        assert_eq!(r.end_from(300), 400);
        assert_eq!(r.end_from(350), 400);
        assert_eq!(r.end_from(500), 500);
        assert!(r.contains(10, 90));
        assert!(!r.contains(90, 110));
        assert!(r.contains(310, 400));
        assert!(r.contains(7, 7));
        assert_eq!(Ranges::new().end_from(0), 0);
    }

    #[test]
    fn downloads_are_pointed_where_the_player_reads() {
        const MB: i64 = 1 << 20;
        let total = 50 * MB;
        // Nothing yet, nothing running: start where it is wanted.
        assert_eq!(next_download(&Ranges::new(), None, 0, total), Some(0));
        // The beginning is coming in; reading just ahead of it waits for it.
        let r = ranges(&[(0, 2 * MB)]);
        assert_eq!(next_download(&r, Some(0), MB, total), None);
        assert_eq!(next_download(&r, Some(0), 2 * MB + 100, total), None);
        // A seek far ahead moves the download there.
        assert_eq!(next_download(&r, Some(0), 30 * MB, total), Some(30 * MB));
        // Seeking back into a hole moves it back.
        let r = ranges(&[(0, 2 * MB), (30 * MB, 31 * MB)]);
        assert_eq!(next_download(&r, Some(30 * MB), 10 * MB, total), Some(10 * MB));
        // Bytes on disk need nothing, even far from the running download.
        assert_eq!(next_download(&r, Some(30 * MB), MB, total), None);
        // The index at the end of a file that isn't laid out for streaming.
        assert_eq!(next_download(&r, Some(30 * MB), total - 1000, total), Some(total - 1000));
        // Past the end there is nothing to fetch.
        assert_eq!(next_download(&r, None, total, total), None);
    }

    #[test]
    fn requests_are_answered_from_what_is_on_disk() {
        let r = ranges(&[(0, 1000)]);
        // A small read inside the downloaded part: all of it at once.
        assert_eq!(serve(&r, false, 5000, 0, 2), Serve::Data { start: 0, end: 2 });
        // Asking for more than is there: what is there, then wait.
        assert_eq!(serve(&r, false, 5000, 500, 3000), Serve::Data { start: 500, end: 1000 });
        assert_eq!(serve(&r, false, 5000, 1000, 3000), Serve::Wait);
        // Everything handed over: done. Requests are cut at the end of the file.
        assert_eq!(serve(&r, false, 5000, 3000, 3000), Serve::Done);
        assert_eq!(serve(&r, true, 5000, 5000, 9000), Serve::Done);
        // A finished file serves anything, a chunk at a time.
        assert_eq!(serve(&Ranges::new(), true, 5 * CHUNK, 0, 5 * CHUNK), Serve::Data { start: 0, end: CHUNK });
        let big = ranges(&[(0, 4 * CHUNK)]);
        assert_eq!(serve(&big, false, 0, CHUNK, i64::MAX), Serve::Data { start: CHUNK, end: 2 * CHUNK });
    }

    #[test]
    fn file_types_and_addresses() {
        assert_eq!(content_type(b"\0\0\0\x14ftypqt  \0\0\0\0"), "com.apple.quicktime-movie");
        assert_eq!(content_type(b"\0\0\0\x18ftypmp42\0\0\0\0"), "public.mpeg-4");
        assert_eq!(content_type(b""), "public.mpeg-4");
        let url = stream_url(1234);
        assert_eq!(file_of_url(&url), Some(1234));
        assert_eq!(file_of_url("file:///tmp/a.mp4"), None);
    }
}
