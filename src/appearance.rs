//! Pure appearance logic for the per-block overlays: paragraph grouping,
//! background/text-color sampling from the captured pixels, and the fit
//! rule that decides how a block window may grow. No windows crate, no
//! I/O — everything here is unit-testable on synthetic data.
//!
//! All coordinates are capture-image coordinates (physical pixels of the
//! captured rectangle). Pixel buffers are top-down BGRA, 4 bytes/pixel.

use crate::ocr::OcrLine;

/// A paragraph block: a run of OCR lines that visually belong together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    /// Member line texts, whitespace-collapsed, joined with single spaces.
    pub text: String,
    /// Median height of the member lines.
    pub line_height: i32,
}

/// Group OCR lines into paragraph blocks using geometry only.
///
/// Lines are sorted by y (then x). A new block starts before a line when,
/// compared with the previous line, any of these holds:
/// 1. the vertical gap exceeds 1.0x the previous line's height,
/// 2. the line-start x jumps by more than 1.0x the previous height,
/// 3. the line height changes by more than 40%.
/// All comparisons are strict: exactly at the threshold does not split.
///
/// One more rule sits above the pairwise ones: a line that belongs to
/// a center-aligned run (see `centered_run_membership`) always forms
/// its own block, and the run is fenced off from the lines around it.
/// A menu column is not a paragraph — merging its items produces one
/// block whose translation reflows as wrapped prose instead of
/// landing item by item.
pub fn group_lines(lines: &[OcrLine]) -> Vec<Block> {
    sorted_line_groups(lines)
        .iter()
        .map(|group| make_block(group))
        .collect()
}

/// The line groups behind `group_lines`: the sorted lines
/// partitioned into the runs that become blocks, in block order.
/// `split_blocks_by_line_color` consumes the same partition to learn
/// each block's exact members — deriving membership from rectangle
/// containment instead lets a line that grouping assigned to a later
/// block be claimed by an earlier block whose box happens to contain
/// it, which renders the line twice.
fn sorted_line_groups<'a>(lines: &'a [OcrLine]) -> Vec<Vec<&'a OcrLine>> {
    let mut sorted: Vec<&OcrLine> = lines
        .iter()
        .filter(|l| !l.text.trim().is_empty() && l.w > 0 && l.h > 0)
        .collect();
    sorted.sort_by(|a, b| a.y.cmp(&b.y).then(a.x.cmp(&b.x)));
    let centered = centered_run_membership(&sorted);

    let mut groups: Vec<Vec<&OcrLine>> = Vec::new();
    let mut current: Vec<&OcrLine> = Vec::new();
    let mut prev: Option<&OcrLine> = None;
    for (i, &line) in sorted.iter().enumerate() {
        if let Some(p) = prev {
            let gap = line.y - (p.y + p.h);
            let mut split =
                gap > p.h || (line.x - p.x).abs() > p.h || (line.h - p.h).abs() * 5 > p.h * 2;
            if centered[i] || centered[i - 1] {
                split = true;
            }
            if split {
                groups.push(std::mem::take(&mut current));
            }
        }
        current.push(line);
        prev = Some(line);
    }
    if !current.is_empty() {
        groups.push(current);
    }
    groups
}

/// Minimum number of lines in a center-aligned run. Two stacked
/// centered lines (a title and its subtitle) stay an ordinary
/// geometric decision; three or more rhythmically identical rows
/// are a menu, not a paragraph.
const CENTERED_RUN_MIN: usize = 3;

/// Mark the lines that belong to a center-aligned run: at least
/// [`CENTERED_RUN_MIN`] consecutive lines whose centers stay within
/// a quarter line height of each other, whose vertical pitch is
/// uniform (every pitch within [2/3, 3/2] of the previous pitch and
/// of the run's median pitch), and whose left AND right edges each
/// wander by at least one line height across the run.
///
/// Centered text is the mirror image of a paragraph: constant
/// center, both edges wandering as the widths change. Every
/// paragraph form fails at least one condition —
/// - left-aligned / ragged-right: the left edges coincide (no left
///   wander), and the centers drift with the widths;
/// - justified: both edges coincide (no wander at all);
/// - right-aligned: the right edges coincide (no right wander);
/// - first-line indent / hanging indent: only one line's edge
///   moves, so the center spread and the still edge give it away.
///
/// Growth (center + pitch only) can overshoot into a neighbouring
/// element that happens to share the center — a full-width
/// paragraph directly above or below the menu — so the grown run
/// is trimmed at both ends before it is accepted:
/// - an end line that continues a same-box stretch (its box matches
///   a neighbour's within a few px, in a chain of at least two such
///   pairs) is a paragraph line, not a menu item. A single same-box
///   pair at an end loses only its outer line to the trim; with a
///   long enough run behind it, the inner line is still marked.
/// - an end line whose removal more than halves the center spread
///   is an outlier against the run's tight core (a header whose
///   center is a few px off the menu's).
/// - if the median-pitch check fails, the end whose pitch deviates
///   most from the median is dropped, whichever end that is, and
///   the trimmed run is re-validated.
/// Trimming may reduce the run below the minimum; it is then
/// rejected and the scan retries from the next line, which is how
/// a menu hiding behind a trimmed header is still found whole.
///
/// A centered poem or address block DOES qualify and is split into
/// per-line blocks on purpose: each line keeps its own position and
/// is translated on its own, which preserves the layout better than
/// one merged block whose translation reflows — and the small-block
/// batching still groups the API calls, so little context is lost.
fn centered_run_membership(sorted: &[&OcrLine]) -> Vec<bool> {
    let n = sorted.len();
    let mut member = vec![false; n];
    // Doubled center coordinate (2*x + w) keeps halves exact in i32.
    let center2 = |l: &OcrLine| 2 * l.x + l.w;
    // Two lines with (nearly) the same box: the signature of a
    // paragraph continuing. A few px of slack for OCR jitter.
    let same_box =
        |a: &OcrLine, b: &OcrLine| (a.x - b.x).abs() <= 3 && ((a.x + a.w) - (b.x + b.w)).abs() <= 3;
    let median = |values: &mut Vec<i32>| {
        values.sort_unstable();
        values[values.len() / 2]
    };
    let spread = |lo: usize, hi: usize| {
        let mut mn = i32::MAX;
        let mut mx = i32::MIN;
        for l in &sorted[lo..=hi] {
            let c = center2(l);
            mn = mn.min(c);
            mx = mx.max(c);
        }
        mx - mn
    };
    let mut start = 0;
    while start + CENTERED_RUN_MIN <= n {
        // Grow the longest run starting at `start` that keeps the
        // center spread and the pairwise pitch rhythm.
        let mut end = start; // inclusive
        let mut c_min = center2(sorted[start]);
        let mut c_max = c_min;
        let mut pitches: Vec<i32> = Vec::new();
        while end + 1 < n {
            let pitch = sorted[end + 1].y - sorted[end].y;
            if pitch <= 0 {
                break;
            }
            if let Some(&last) = pitches.last() {
                if pitch * 3 < last * 2 || pitch * 2 > last * 3 {
                    break;
                }
            }
            let nc = center2(sorted[end + 1]);
            let lo_c = c_min.min(nc);
            let hi_c = c_max.max(nc);
            let mut heights: Vec<i32> = sorted[start..=end + 1].iter().map(|l| l.h).collect();
            // Center spread in doubled px may not exceed half the
            // run's median line height (a quarter height in px).
            if hi_c - lo_c > median(&mut heights) / 2 {
                break;
            }
            c_min = lo_c;
            c_max = hi_c;
            pitches.push(pitch);
            end += 1;
        }
        if end + 1 - start < CENTERED_RUN_MIN {
            start += 1;
            continue;
        }
        // Validate the grown run, trimming the ends as described
        // above. `ps` holds the pitches between lo..=hi and shrinks
        // in step with the trims.
        let mut lo = start;
        let mut hi = end;
        let mut ps: Vec<i32> = pitches;
        let accepted = 'validate: loop {
            // Edge trims, repeated until neither end moves.
            loop {
                if hi <= lo {
                    break;
                }
                let head_out = same_box(sorted[lo], sorted[lo + 1])
                    || (lo >= 2
                        && same_box(sorted[lo - 1], sorted[lo])
                        && same_box(sorted[lo - 2], sorted[lo - 1]))
                    || spread(lo, hi) > spread(lo + 1, hi) * 2;
                if head_out {
                    lo += 1;
                    ps.remove(0);
                    continue;
                }
                let tail_out = (hi + 1 < n && same_box(sorted[hi], sorted[hi + 1]))
                    || (hi >= lo + 2
                        && same_box(sorted[hi - 1], sorted[hi])
                        && same_box(sorted[hi - 2], sorted[hi - 1]))
                    || spread(lo, hi) > spread(lo, hi - 1) * 2;
                if tail_out {
                    hi -= 1;
                    ps.pop();
                    continue;
                }
                break;
            }
            if hi + 1 - lo < CENTERED_RUN_MIN {
                break 'validate false;
            }
            // The pairwise pitch check can chain gradual drift, so
            // the whole run must also sit within [2/3, 3/2] of its
            // median pitch.
            let mut sorted_ps = ps.clone();
            let med = median(&mut sorted_ps);
            if ps.iter().all(|&p| p * 3 >= med * 2 && p * 2 <= med * 3) {
                // Final check: BOTH edges must actually wander. One
                // still edge means an aligned paragraph, not a menu.
                let run = &sorted[lo..=hi];
                let left_wander =
                    run.iter().map(|l| l.x).max().unwrap() - run.iter().map(|l| l.x).min().unwrap();
                let right_wander = run.iter().map(|l| l.x + l.w).max().unwrap()
                    - run.iter().map(|l| l.x + l.w).min().unwrap();
                let mut heights: Vec<i32> = run.iter().map(|l| l.h).collect();
                let median_h = median(&mut heights);
                break 'validate left_wander >= median_h && right_wander >= median_h;
            }
            if hi + 1 - lo <= CENTERED_RUN_MIN {
                break 'validate false;
            }
            // Drop the end whose pitch deviates most from the
            // median (a spacing element drifting away from the
            // menu, at either end), then re-validate.
            let dev = |p: i32| {
                let p = p as f64;
                let m = med as f64;
                (p / m).max(m / p)
            };
            if dev(ps[0]) > dev(ps[ps.len() - 1]) {
                lo += 1;
                ps.remove(0);
            } else {
                hi -= 1;
                ps.pop();
            }
        };
        if accepted {
            for m in member.iter_mut().take(hi + 1).skip(lo) {
                *m = true;
            }
            start = hi + 1;
            continue;
        }
        start += 1;
    }
    member
}

fn make_block(lines: &[&OcrLine]) -> Block {
    let left = lines.iter().map(|l| l.x).min().unwrap_or(0);
    let top = lines.iter().map(|l| l.y).min().unwrap_or(0);
    let right = lines.iter().map(|l| l.x + l.w).max().unwrap_or(0);
    let bottom = lines.iter().map(|l| l.y + l.h).max().unwrap_or(0);
    let text = lines
        .iter()
        .map(|l| l.text.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>()
        .join(" ");
    let mut heights: Vec<i32> = lines.iter().map(|l| l.h).collect();
    let line_height = median_px(&mut heights);
    Block {
        x: left,
        y: top,
        w: right - left,
        h: bottom - top,
        text,
        line_height,
    }
}

/// The mode color of the ring just outside a rectangle (the
/// `band`-px frame around it, clipped to the image), with the mode
/// bucket's share of the ring. None when the ring is empty.
fn ring_mode_color(
    pixels: &[u8],
    img_w: i32,
    img_h: i32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    band: i32,
) -> Option<([u8; 3], f64)> {
    let (ox0, oy0) = ((x - band).max(0), (y - band).max(0));
    let (ox1, oy1) = ((x + w + band).min(img_w), (y + h + band).min(img_h));
    let mut samples: Vec<[u8; 3]> = Vec::new();
    for yy in oy0..oy1 {
        for xx in ox0..ox1 {
            if xx >= x && xx < x + w && yy >= y && yy < y + h {
                continue;
            }
            samples.push(px_rgb(pixels, img_w, xx, yy));
        }
    }
    if samples.is_empty() {
        return None;
    }
    let total = samples.len() as f64;
    mode_color(&samples).map(|(color, count)| (color, count as f64 / total))
}

/// Hue sector (0..12, 30 degrees each) of a color when it is
/// saturated enough for hue to be meaningful (saturation >= 0.25);
/// None for near-gray colors, whose hue is noise.
fn hue_sector(c: [u8; 3]) -> Option<usize> {
    let (r, g, b) = (c[0] as f64, c[1] as f64, c[2] as f64);
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    if mx <= 0.0 || (mx - mn) / mx < 0.25 {
        return None;
    }
    let d = mx - mn;
    let hue = if mx == r {
        60.0 * (((g - b) / d) % 6.0)
    } else if mx == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let hue = if hue < 0.0 { hue + 360.0 } else { hue };
    Some(((hue / 30.0) as usize) % 12)
}

/// Minimal arc (in sectors, 1..=12) covering every significant hue
/// sector — one holding >= 8% of the saturated ink. 0 when there is
/// no significant sector. Real gradient glyphs (gold digits, sepia
/// display letters) keep their hues inside a short contiguous arc
/// (measured 2); a multi-hue logo spans most of the wheel
/// (measured 7).
fn hue_cover_arc(sector_counts: &[usize; 12], sat_ink: usize) -> i32 {
    if sat_ink == 0 {
        return 0;
    }
    let sig: Vec<usize> = (0..12)
        .filter(|&i| sector_counts[i] * 25 >= sat_ink * 2)
        .collect();
    if sig.is_empty() {
        return 0;
    }
    let mut best = 12usize;
    for &start in &sig {
        let span = sig
            .iter()
            .map(|&t| (t + 12 - start) % 12)
            .max()
            .unwrap_or(0)
            + 1;
        best = best.min(span);
    }
    best as i32
}

/// (saturated ink count, hue cover arc) of the ink inside a rect,
/// where ink = pixels at least INK_DISTANCE from the given
/// background color.
fn ink_hue_stats(
    pixels: &[u8],
    img_w: i32,
    img_h: i32,
    rect: (i32, i32, i32, i32),
    bg: [u8; 3],
) -> (usize, i32) {
    let (x0, y0, w, h) = rect;
    if w <= 0 || h <= 0 || img_w <= 0 {
        return (0, 0);
    }
    let mut sectors = [0usize; 12];
    let mut sat_ink = 0usize;
    for y in y0.max(0)..(y0 + h).min(img_h) {
        for x in x0.max(0)..(x0 + w).min(img_w) {
            let c = px_rgb(pixels, img_w, x, y);
            if color_dist_sq(c, bg) >= INK_DISTANCE_SQ {
                if let Some(sec) = hue_sector(c) {
                    sectors[sec] += 1;
                    sat_ink += 1;
                }
            }
        }
    }
    (sat_ink, hue_cover_arc(&sectors, sat_ink))
}

/// The longest run of alphanumeric characters in a word's text.
fn longest_alnum_run(text: &str) -> usize {
    let mut best = 0usize;
    let mut run = 0usize;
    for c in text.chars() {
        if c.is_alphanumeric() {
            run += 1;
            best = best.max(run);
        } else {
            run = 0;
        }
    }
    best
}

/// Whether a word's text shape makes it worth a pixel-level icon
/// check at all: the longest alphanumeric run is at most one
/// character. Real words of two or more letters are never icon
/// candidates, and neither is anything the pixel tests would have
/// to guess about — the gate keeps the pixel tests away from real
/// text almost everywhere.
fn word_is_icon_suspect(text: &str) -> bool {
    longest_alnum_run(text) <= 1
}

/// Whether a suspect word's pixels say "icon", not "glyph". Three
/// independent tests, each measured on real screens whose icons
/// OCR read as words:
///
/// - Multi-hue ink: a gradient logo read as "A" spreads its
///   saturated ink over a 7-sector hue arc (red + cyan + blue
///   families). Bucket fragmentation cannot separate it from
///   real glyphs — a large gold digit and a sepia display letter
///   fragment into MORE buckets than the logo — but their hues
///   stay inside a 2-sector arc, so the arc can.
/// - Foreign flat island: a button's arrow glyph read as "'t"
///   sits inside the button's flat disc fill, so the ring just
///   outside the word rectangle is one flat color (share >= 85%)
///   that is visibly different from the line's background yet too
///   close to it (contrast below MIN_CONTRAST) to be the line's
///   own highlight — the disc is a foreign surface the line's
///   background sampling never voted for. A real word on a real
///   button keeps its letters (two or more, so not suspect), and
///   a word on its own line's highlight sees ring == line
///   background, so neither trips this.
/// - A drawn frame: see `word_has_frame_shape`. A monochrome
///   outline icon (an app mark read as "(E)", a folder read as
///   "D") defeats both tests above by design — one hue, and the
///   ring around it is the line's own background — but its
///   outline runs straight along the word rectangle's edges and
///   its hollow interior encloses a void no glyph encloses.
fn word_looks_like_icon(
    pixels: &[u8],
    img_w: i32,
    img_h: i32,
    word: &crate::ocr::OcrWord,
    line_bg: [u8; 3],
    line_h: i32,
) -> bool {
    // T1: multi-hue ink (a gradient logo / app mark). Bucket
    // fragmentation alone cannot judge this — large real glyphs
    // with a one-hue gradient (a gold digit, a sepia display
    // letter) fragment into MORE buckets than a small logo. The
    // hue spread can: those glyphs keep every saturated pixel
    // inside a 2-sector arc, while the measured logo's saturated
    // ink spans a 7-sector arc (red + cyan + blue families).
    let (sat_ink, arc) = ink_hue_stats(
        pixels,
        img_w,
        img_h,
        (word.x, word.y, word.w, word.h),
        line_bg,
    );
    if sat_ink >= 30 && arc >= 6 {
        return true;
    }
    // T2: a foreign flat island under the glyph (a button disc).
    // A missing ring sample skips only this test, not the rest.
    let t2 = match ring_mode_color(pixels, img_w, img_h, word.x, word.y, word.w, word.h, 3) {
        Some((ring, share))
            if share >= 0.85
                && color_dist_sq(ring, line_bg) >= INK_DISTANCE_SQ
                && contrast_ratio(ring, line_bg) < MIN_CONTRAST =>
        {
            // The surface must be a surface, not a chip: a real
            // one-character token can sit on a small local
            // highlight (an inline-code chip, a keytop) whose fill
            // passes every test above, while a button disc extends
            // well past the word in every direction. Probe the
            // frame beyond the inner ring — if the same color does
            // not dominate there too, the "surface" is chip-sized
            // and the word keeps its text.
            match ring_mode_color(
                pixels,
                img_w,
                img_h,
                word.x - 3,
                word.y - 3,
                word.w + 6,
                word.h + 6,
                (word.h / 2).max(4),
            ) {
                Some((outer_color, outer_share)) => {
                    outer_share >= 0.70 && color_dist_sq(outer_color, ring) < INK_DISTANCE_SQ
                }
                None => false,
            }
        }
        _ => false,
    };
    if t2 {
        return true;
    }
    // T3: a drawn frame (an outline icon read as a letter).
    word_has_frame_shape(pixels, img_w, img_h, word, line_bg, line_h)
}

/// Ink coverage of a word rectangle's four edges, in the order
/// [top, bottom, left, right]: for the top and bottom edges, the
/// share of the rectangle's columns whose outer band holds ink;
/// for the left and right, the share of its rows. The band is
/// 2px (less for tiny rectangles); ink is a pixel at least
/// INK_DISTANCE from the line background.
fn word_edge_coverages(
    pixels: &[u8],
    img_w: i32,
    img_h: i32,
    word: &crate::ocr::OcrWord,
    bg: [u8; 3],
) -> [f64; 4] {
    let mut cov = [0.0; 4];
    if word.w <= 0 || word.h <= 0 || img_w <= 0 {
        return cov;
    }
    let band = 2.min(word.w).min(word.h).max(1);
    let ink = |x: i32, y: i32| {
        x >= 0
            && y >= 0
            && x < img_w
            && y < img_h
            && color_dist_sq(px_rgb(pixels, img_w, x, y), bg) >= INK_DISTANCE_SQ
    };
    let mut hits = 0;
    for x in word.x..word.x + word.w {
        if (0..band).any(|d| ink(x, word.y + d)) {
            hits += 1;
        }
    }
    cov[0] = hits as f64 / word.w as f64;
    let mut hits = 0;
    for x in word.x..word.x + word.w {
        if (0..band).any(|d| ink(x, word.y + word.h - 1 - d)) {
            hits += 1;
        }
    }
    cov[1] = hits as f64 / word.w as f64;
    let mut hits = 0;
    for y in word.y..word.y + word.h {
        if (0..band).any(|d| ink(word.x + d, y)) {
            hits += 1;
        }
    }
    cov[2] = hits as f64 / word.h as f64;
    let mut hits = 0;
    for y in word.y..word.y + word.h {
        if (0..band).any(|d| ink(word.x + word.w - 1 - d, y)) {
            hits += 1;
        }
    }
    cov[3] = hits as f64 / word.h as f64;
    cov
}

/// The share of a word rectangle's area that is enclosed
/// background: pixels within INK_DISTANCE of the line background
/// that cannot be reached from the rectangle's border without
/// crossing ink (4-connected flood). A hollow drawn shape — an
/// outline icon's frame, a magnifier's ring — encloses a large
/// void; open glyphs and solid marks enclose almost none.
/// Measured across the fixture corpus: real one-letter words and
/// symbol tokens stay at or below 0.13 (the maximum is the
/// counter of a real "a"), while the absorbed icons sit at 0.29
/// and above. Rectangles too large to be a word are not judged.
fn enclosed_void_share(
    pixels: &[u8],
    img_w: i32,
    img_h: i32,
    word: &crate::ocr::OcrWord,
    bg: [u8; 3],
) -> f64 {
    let (w, h) = (word.w, word.h);
    if w <= 0 || h <= 0 || img_w <= 0 || (w as i64) * (h as i64) > 4_000_000 {
        return 0.0;
    }
    let mut ink_mask = vec![false; (w * h) as usize];
    for ly in 0..h {
        for lx in 0..w {
            let (x, y) = (word.x + lx, word.y + ly);
            if x >= 0 && y >= 0 && x < img_w && y < img_h {
                ink_mask[(ly * w + lx) as usize] =
                    color_dist_sq(px_rgb(pixels, img_w, x, y), bg) >= INK_DISTANCE_SQ;
            }
        }
    }
    let idx = |lx: i32, ly: i32| (ly * w + lx) as usize;
    let mut reached = vec![false; (w * h) as usize];
    let mut stack: Vec<(i32, i32)> = Vec::new();
    for lx in 0..w {
        for ly in [0, h - 1] {
            if !ink_mask[idx(lx, ly)] && !reached[idx(lx, ly)] {
                reached[idx(lx, ly)] = true;
                stack.push((lx, ly));
            }
        }
    }
    for ly in 0..h {
        for lx in [0, w - 1] {
            if !ink_mask[idx(lx, ly)] && !reached[idx(lx, ly)] {
                reached[idx(lx, ly)] = true;
                stack.push((lx, ly));
            }
        }
    }
    while let Some((lx, ly)) = stack.pop() {
        for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let (nx, ny) = (lx + dx, ly + dy);
            if nx >= 0
                && ny >= 0
                && nx < w
                && ny < h
                && !ink_mask[idx(nx, ny)]
                && !reached[idx(nx, ny)]
            {
                reached[idx(nx, ny)] = true;
                stack.push((nx, ny));
            }
        }
    }
    let void = (0..(w * h) as usize)
        .filter(|&i| !ink_mask[i] && !reached[i])
        .count();
    void as f64 / (w * h) as f64
}

/// Whether a suspect word's shape is a drawn frame rather than a
/// glyph. The frame's outline runs straight along at least three
/// of the word rectangle's four edges (coverage >= 0.80; a curved
/// or stemmed glyph reaches that on at most one edge — measured
/// maxima for real O/0 letters are ~0.52, and a real D touches
/// 0.80 on its stem edge only), the hollow interior encloses a
/// void of at least 0.20 of the rectangle (the glyphs that do hug
/// three or more edges — S, g, I, ! — enclose ~0; counter-bearing
/// letters stay at or below 0.13), and the mark spans at least
/// 0.8 of its line's height, as the icons it convicts do
/// (0.95-1.0 measured; a real capital sits at ~0.7 of its line).
/// Measured on the whole-screen fixture at both scales: the app
/// mark "(E)"/"[E" (all four edges 0.92-1.00, void 0.29/0.39) and
/// the folder read as "D" (three to four edges 0.84-1.00, void
/// 0.34/0.55).
fn word_has_frame_shape(
    pixels: &[u8],
    img_w: i32,
    img_h: i32,
    word: &crate::ocr::OcrWord,
    line_bg: [u8; 3],
    line_h: i32,
) -> bool {
    if word.w <= 0 || word.h <= 0 || line_h <= 0 || word.h * 5 < line_h * 4 {
        return false;
    }
    let cov = word_edge_coverages(pixels, img_w, img_h, word, line_bg);
    cov.iter().filter(|&&c| c >= 0.80).count() >= 3
        && enclosed_void_share(pixels, img_w, img_h, word, line_bg) >= 0.20
}

/// Rebuild a line's text and rectangle from a subset of its
/// words, after a cleaning stage removed the rest.
fn rebuild_line(words: Vec<crate::ocr::OcrWord>) -> OcrLine {
    let left = words.iter().map(|w| w.x).min().unwrap_or(0);
    let top = words.iter().map(|w| w.y).min().unwrap_or(0);
    let right = words.iter().map(|w| w.x + w.w).max().unwrap_or(0);
    let bottom = words.iter().map(|w| w.y + w.h).max().unwrap_or(0);
    OcrLine {
        text: words
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" "),
        x: left,
        y: top,
        w: right - left,
        h: bottom - top,
        words,
    }
}

/// Remove OCR "words" that are actually icons from every line,
/// before grouping: a toolbar logo read as "A", a button's arrow
/// read as "'t". Such a word is worse than a lost word — it drags
/// its line's rectangle across everything between it and the real
/// text (a microphone icon inside the span was painted over, a
/// button disc at the edge was bitten into, and the disc's flat
/// fill then poisoned the line's text-color vote), and the garbage
/// token itself is sent to the translator.
///
/// Only words whose text shape is already implausible as a word
/// (see `word_is_icon_suspect`) face the pixel tests, and the
/// tests key on pixel evidence a real glyph cannot produce, so
/// real one-letter words ("a", "I") and symbol tokens ("@", "$")
/// survive: they are single-hue and sit on their own line's
/// background. One shape still survives these tests: a plain ring
/// or a genuinely glyph-shaped mark (a magnifier read as "Q") —
/// its conviction needs the spacing evidence of
/// `detach_edge_icon_words`, which runs next.
///
/// Lines without word-level data pass through unchanged. A line
/// whose words are all removed disappears; a partially cleaned
/// line's text and rectangle are rebuilt from the surviving words.
///
/// The dropped words come back with the lines: their rectangles
/// are known icon territory, and the caller registers them as
/// obstacles so no cover extension or fit growth repaints them.
/// (The beside-the-block cluster scan cannot be trusted to catch
/// them again on its own — a tall icon's decisive hue rows can
/// fall outside the neighboring block's band, as the measured
/// logo's red apex rows did.)
pub fn drop_icon_words(
    pixels: &[u8],
    img_w: i32,
    img_h: i32,
    lines: Vec<OcrLine>,
) -> (Vec<OcrLine>, Vec<crate::ocr::OcrWord>) {
    if img_w <= 0 || img_h <= 0 || pixels.len() != (img_w as usize) * (img_h as usize) * 4 {
        return (lines, Vec::new());
    }
    let mut out: Vec<OcrLine> = Vec::new();
    let mut dropped: Vec<crate::ocr::OcrWord> = Vec::new();
    for line in lines {
        if line.words.is_empty() {
            out.push(line);
            continue;
        }
        let Some((line_bg, _)) = ring_mode_color(
            pixels, img_w, img_h, line.x, line.y, line.w, line.h, BAND_PX,
        ) else {
            out.push(line);
            continue;
        };
        let mut kept: Vec<crate::ocr::OcrWord> = Vec::new();
        for w in &line.words {
            if word_is_icon_suspect(&w.text)
                && word_looks_like_icon(pixels, img_w, img_h, w, line_bg, line.h)
            {
                dropped.push(w.clone());
            } else {
                kept.push(w.clone());
            }
        }
        if kept.len() == line.words.len() {
            out.push(line);
            continue;
        }
        if kept.is_empty() {
            continue;
        }
        out.push(rebuild_line(kept));
    }
    (out, dropped)
}

/// Whether a word at a line's edge could be an icon for the
/// spacing test in `detach_edge_icon_words`: at most three
/// characters, at most a two-character alphanumeric run, and at
/// least one letter. The letter requirement keeps the test away
/// from tokens that are legitimately numeric or symbolic — "-1"
/// in "-1 Iron and Obsidian costs" is real text, and a bullet is
/// a symbol that belongs to its item, not a word.
fn edge_token_is_suspect(text: &str) -> bool {
    text.chars().count() <= 3
        && text.chars().any(|c| c.is_alphabetic())
        && longest_alnum_run(text) <= 2
}

/// Whether the suspect token at one edge of a line detaches,
/// judged by the gap between it and the rest of the line. The
/// gap must be wide in the line's own terms: at least twice the
/// tightest other word gap in the line and at least half the
/// line height. Gaps under 2px are contact, not spacing, and do
/// not set the base. (Measured icon gaps: 0.6-1.4 line heights
/// and 2.0-4.8x the tightest real gap; the widest real edge
/// tokens in the corpus — a code sample's trailing "'x", a
/// table's "1m" — reach only ~0.55 of the required ratio.) A
/// two-word line has no other gap to compare against, so there
/// the gap must reach 0.6 of the line height AND the token's
/// pixels must enclose the void of a hollow drawn shape (see
/// `enclosed_void_share`): the magnifier read as "Q" encloses
/// 0.33 of its rectangle, while a real "A" or "I" at a line's
/// edge encloses at most 0.13. What remains after detaching
/// must still hold a real word (a two-plus-character
/// alphanumeric run), so a line is never reduced to symbols —
/// `detach_edge_icon_words` re-checks that promise for the case
/// where both edges detach at once.
fn edge_token_detaches(
    pixels: &[u8],
    img_w: i32,
    img_h: i32,
    line: &OcrLine,
    words: &[crate::ocr::OcrWord],
    gaps: &[i32],
    leading: bool,
    line_bg: [u8; 3],
) -> bool {
    let (cand, gap, others, rest) = if leading {
        (&words[0], gaps[0], &gaps[1..], &words[1..])
    } else {
        let last = words.len() - 1;
        (
            &words[last],
            gaps[last - 1],
            &gaps[..last - 1],
            &words[..last],
        )
    };
    if !edge_token_is_suspect(&cand.text) {
        return false;
    }
    if !rest.iter().any(|w| longest_alnum_run(&w.text) >= 2) {
        return false;
    }
    match others.iter().copied().filter(|&g| g >= 2).min() {
        Some(base) => gap >= 2 * base && gap * 2 >= line.h,
        None => {
            gap * 5 >= line.h * 3
                && enclosed_void_share(pixels, img_w, img_h, cand, line_bg) >= 0.25
        }
    }
}

/// Detach icon words that OCR merged into a line's edges, after
/// `drop_icon_words` has taken the words pixel evidence alone
/// can convict. On a large, text-rich canvas WinRT OCR attaches
/// nearby icon strokes to the nearest line as a "word" — an app
/// mark read as "(E)" beside the window title, a magnifier read
/// as "Q" beside "Search", a folder read as "D", a branch mark
/// read as "to". A plain ring or a two-letter mark has a glyph's
/// shape, so the intake pixel tests cannot convict it (a fill or
/// void threshold that catches the magnifier also catches real
/// "Ö"/"0" glyphs — their measured values interleave). What the
/// pixel tests cannot see is the spacing: an icon sits at an
/// icon's distance from the text it decorates, not at a word's
/// distance, so the detached token is judged by the gap evidence
/// in `edge_token_detaches` instead.
///
/// The detached words leave their lines' text and span, and come
/// back with the lines exactly like dropped words: the caller
/// registers their rectangles as obstacles, so the icon is never
/// painted over and the garbage token never reaches the
/// translator. Lines without word-level data, and lines where
/// neither edge token detaches, pass through unchanged.
pub fn detach_edge_icon_words(
    pixels: &[u8],
    img_w: i32,
    img_h: i32,
    lines: Vec<OcrLine>,
) -> (Vec<OcrLine>, Vec<crate::ocr::OcrWord>) {
    if img_w <= 0 || img_h <= 0 || pixels.len() != (img_w as usize) * (img_h as usize) * 4 {
        return (lines, Vec::new());
    }
    let mut out: Vec<OcrLine> = Vec::new();
    let mut detached: Vec<crate::ocr::OcrWord> = Vec::new();
    for line in lines {
        if line.words.len() < 2 {
            out.push(line);
            continue;
        }
        let Some((line_bg, _)) = ring_mode_color(
            pixels, img_w, img_h, line.x, line.y, line.w, line.h, BAND_PX,
        ) else {
            out.push(line);
            continue;
        };
        let mut words: Vec<crate::ocr::OcrWord> = line.words.clone();
        words.sort_by_key(|w| w.x);
        // Gaps are measured against the running right edge, not
        // the immediate predecessor: a word contained inside an
        // earlier word's span must not inflate the next word's
        // gap (its distance from the text is to the outer word).
        let mut gaps: Vec<i32> = Vec::with_capacity(words.len() - 1);
        let mut max_right = words[0].x + words[0].w;
        for w in &words[1..] {
            gaps.push(w.x - max_right);
            max_right = max_right.max(w.x + w.w);
        }
        // Both verdicts judge the line as OCR built it; a token
        // detached at one edge never changes the other's evidence.
        let lead = edge_token_detaches(pixels, img_w, img_h, &line, &words, &gaps, true, line_bg);
        let trail = edge_token_detaches(pixels, img_w, img_h, &line, &words, &gaps, false, line_bg);
        // Each verdict protects its own remainder, but a token
        // with a two-character run is both a suspect and a valid
        // remainder for the other edge: if both edges detach, the
        // remainder is the middle alone, so re-check it. When the
        // middle holds no real word, neither edge detaches.
        let (lead, trail) = if lead && trail {
            let middle_has_word = words[1..words.len() - 1]
                .iter()
                .any(|w| longest_alnum_run(&w.text) >= 2);
            (middle_has_word, middle_has_word)
        } else {
            (lead, trail)
        };
        if !lead && !trail {
            out.push(line);
            continue;
        }
        let n = words.len();
        let mut kept: Vec<crate::ocr::OcrWord> = Vec::new();
        for (i, w) in words.into_iter().enumerate() {
            if (i == 0 && lead) || (i == n - 1 && trail) {
                detached.push(w);
            } else {
                kept.push(w);
            }
        }
        if kept.is_empty() {
            // The joint re-check above keeps a real word in the
            // remainder, so this is unreachable; never emit a
            // phantom line if it somehow happened anyway.
            continue;
        }
        out.push(rebuild_line(kept));
    }
    (out, detached)
}

/// How a block's background is repainted under the translation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BgFill {
    /// One flat RGB color (the overwhelmingly common case: web pages,
    /// documents, app UI).
    Flat([u8; 3]),
    /// Reconstructed interior pixels (BGRA, block.w * block.h * 4) for
    /// non-flat backgrounds such as gradients, built by bilinear
    /// interpolation from the pixels just outside the block.
    Gradient(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Appearance {
    pub bg: BgFill,
    /// RGB text color.
    pub text_color: [u8; 3],
}

/// Width of the sampling ring around a block, in capture pixels.
const BAND_PX: i32 = 4;
/// Lines sampled outside each edge for the gradient reconstruction.
/// The reconstruction takes the per-channel median over this many
/// rows/columns just outside the edge instead of trusting a single
/// line: OCR word rects can sit a pixel or two inside the actual
/// glyphs, so the first line outside a block often carries glyph
/// fringes (descender tips, anti-aliasing) that a single-line sample
/// would smear across the whole fill.
const EDGE_SAMPLE_LINES: i32 = 5;
/// A background counts as flat when the mode color bucket covers at
/// least this share of the sampling band.
const FLAT_SHARE: f64 = 0.85;
/// Squared RGB distance at which a pixel counts as "ink" rather than
/// background (distance 30).
const INK_DISTANCE_SQ: i32 = 30 * 30;
/// Minimum WCAG contrast ratio for adopting a sampled text color.
/// The sampled color is the source's own ink: text the source itself
/// shows at low contrast — a light-gray footnote on white, a dimmed
/// entry on a dark menu — is reproduced as-is. Forcing such ink to
/// pure black or white is more visible than the original but
/// unfaithful, and the hard switch was measured erasing deliberate
/// grays (a #a3a3a3 footnote at 2.5:1 came out black; #bcbcbc draft
/// text at 1.9:1 came out black; dimmed menu text at 2.5:1 came out
/// white). The floor sits at 1.8: below it the winning bucket is
/// more likely background texture than ink — grays barely off the
/// page at ~1.7:1 still fall back — so the readable fallback takes
/// over there.
const MIN_CONTRAST: f64 = 1.8;
/// Background luminance at which black and white text give equal
/// contrast; the fallback picks the readable side of it.
const LUMINANCE_BRANCH: f64 = 0.179;
/// Squared RGB distance at which two lines' dominant ink colors count
/// as materially different for `split_blocks_by_line_color`. 75 per
/// channel-ish: a blue link line against white body text is ~185,
/// while a merely dimmer shade of the same text (secondary gray) is
/// ~58 and must NOT split — a shade still renders faithfully enough
/// from the block's single voted color, a different hue does not.
const LINE_COLOR_SPLIT_DIST_SQ: i32 = 75 * 75;

fn px_rgb(pixels: &[u8], img_w: i32, x: i32, y: i32) -> [u8; 3] {
    let idx = ((y * img_w + x) * 4) as usize;
    [pixels[idx + 2], pixels[idx + 1], pixels[idx]]
}

/// Average RGB of the most common quantized color bucket in `samples`,
/// with the bucket's pixel count. None for empty input.
fn mode_color(samples: &[[u8; 3]]) -> Option<([u8; 3], usize)> {
    use std::collections::HashMap;
    // bucket key -> (sum r, sum g, sum b, count)
    let mut buckets: HashMap<u32, (u64, u64, u64, usize)> = HashMap::new();
    for s in samples {
        let key = ((s[0] as u32 >> 3) << 10) | ((s[1] as u32 >> 3) << 5) | (s[2] as u32 >> 3);
        let entry = buckets.entry(key).or_default();
        entry.0 += s[0] as u64;
        entry.1 += s[1] as u64;
        entry.2 += s[2] as u64;
        entry.3 += 1;
    }
    let (_, (sr, sg, sb, n)) = buckets.into_iter().max_by_key(|(_, v)| v.3)?;
    let avg = |sum: u64| ((sum + (n as u64) / 2) / n as u64) as u8;
    Some(([avg(sr), avg(sg), avg(sb)], n))
}

/// Decide a block's background fill and text color from the captured
/// pixels. Never panics: malformed input yields a white-on-black-safe
/// default of black text on flat white.
pub fn analyze_block(pixels: &[u8], img_w: i32, img_h: i32, block: &Block) -> Appearance {
    analyze(pixels, img_w, img_h, block, block)
}

/// Like `analyze_block`, but the background fill is computed for
/// `cover` — the block's rectangle grown by `cover_rect` so the
/// repaint also hides glyph parts that stick out of the OCR rectangle
/// (ascenders and diacritics above the first line). The text color is
/// still sampled from the ink inside the ORIGINAL `block`: whatever
/// lies in the cover's extra ring must not pollute the ink vote.
pub fn analyze_cover(
    pixels: &[u8],
    img_w: i32,
    img_h: i32,
    block: &Block,
    cover: &Block,
) -> Appearance {
    analyze(pixels, img_w, img_h, block, cover)
}

fn analyze(pixels: &[u8], img_w: i32, img_h: i32, block: &Block, cover: &Block) -> Appearance {
    let fallback_default = Appearance {
        bg: BgFill::Flat([255, 255, 255]),
        text_color: [0, 0, 0],
    };
    if img_w <= 0
        || img_h <= 0
        || pixels.len() != (img_w as usize) * (img_h as usize) * 4
        || block.w <= 0
        || block.h <= 0
        || cover.w <= 0
        || cover.h <= 0
    {
        return fallback_default;
    }
    // The intersections with the image (sampling must stay inside).
    // OCR rectangles come from this same image, so in practice both
    // are fully inside. i64 math: x + w must not overflow for
    // adversarial inputs. The background is sampled around the COVER;
    // the ink is sampled inside the BLOCK.
    let x0 = cover.x.max(0);
    let y0 = cover.y.max(0);
    let x1 = (cover.x as i64 + cover.w as i64).min(img_w as i64) as i32;
    let y1 = (cover.y as i64 + cover.h as i64).min(img_h as i64) as i32;
    if x1 <= x0 || y1 <= y0 {
        return fallback_default;
    }
    let bx0 = block.x.max(0);
    let by0 = block.y.max(0);
    let bx1 = (block.x as i64 + block.w as i64).min(img_w as i64) as i32;
    let by1 = (block.y as i64 + block.h as i64).min(img_h as i64) as i32;
    if bx1 <= bx0 || by1 <= by0 {
        return fallback_default;
    }
    // A gradient fill is allocated at the cover's full size; refuse
    // absurd covers rather than allocating absurd buffers.
    if (cover.w as i64) * (cover.h as i64) > 4 * (img_w as i64) * (img_h as i64) {
        return fallback_default;
    }

    // --- background: sample the band just OUTSIDE the cover (the
    // inside is full of glyph pixels and would poison the vote) ---
    let band_mode = ring_mode_color(pixels, img_w, img_h, x0, y0, x1 - x0, y1 - y0, BAND_PX)
        .or_else(|| {
            // The cover covers (nearly) the whole image: fall back to the
            // 1-px ring just inside the cover's border.
            let mut inner: Vec<[u8; 3]> = Vec::new();
            for y in y0..y1 {
                for x in x0..x1 {
                    if x == x0 || x == x1 - 1 || y == y0 || y == y1 - 1 {
                        inner.push(px_rgb(pixels, img_w, x, y));
                    }
                }
            }
            let total = inner.len() as f64;
            mode_color(&inner).map(|(color, count)| (color, count as f64 / total))
        });

    let (bg, bg_rep) = match band_mode {
        Some((mode_avg, share)) if share >= FLAT_SHARE => (BgFill::Flat(mode_avg), mode_avg),
        _ => {
            // Non-flat: reconstruct the interior by bilinear
            // interpolation from the samples just outside each edge.
            // The fill always covers the FULL cover rect (its
            // documented size is cover.w * cover.h * 4); sampling
            // coordinates are clamped into the image, so a cover
            // hanging off an edge still gets a full-size fill.
            let mut fill = vec![0u8; (cover.w * cover.h * 4) as usize];
            let sample = |x: i32, y: i32| {
                px_rgb(pixels, img_w, x.clamp(0, img_w - 1), y.clamp(0, img_h - 1))
            };
            // Per-channel median over the EDGE_SAMPLE_LINES lines just
            // outside one edge, at one position along that edge.
            let median_line = |values: [[u8; 3]; EDGE_SAMPLE_LINES as usize]| -> [u8; 3] {
                let mut out = [0u8; 3];
                for (c, slot) in out.iter_mut().enumerate() {
                    let mut channel = [0u8; EDGE_SAMPLE_LINES as usize];
                    for (dst, v) in channel.iter_mut().zip(&values) {
                        *dst = v[c];
                    }
                    channel.sort_unstable();
                    *slot = channel[channel.len() / 2];
                }
                out
            };
            let sample_edge =
                |len: i32, base_x: i32, base_y: i32, horizontal: bool| -> Vec<[u8; 3]> {
                    (0..len)
                        .map(|p| {
                            let mut v = [[0u8; 3]; EDGE_SAMPLE_LINES as usize];
                            for (i, slot) in v.iter_mut().enumerate() {
                                let (x, y) = if horizontal {
                                    (base_x + p, base_y + i as i32)
                                } else {
                                    (base_x + i as i32, base_y + p)
                                };
                                *slot = sample(x, y);
                            }
                            median_line(v)
                        })
                        .collect()
                };
            let tops = sample_edge(cover.w, cover.x, cover.y - EDGE_SAMPLE_LINES, true);
            let bottoms = sample_edge(cover.w, cover.x, cover.y + cover.h, true);
            let lefts = sample_edge(cover.h, cover.x - EDGE_SAMPLE_LINES, cover.y, false);
            let rights = sample_edge(cover.h, cover.x + cover.w, cover.y, false);
            for py in 0..cover.h {
                for px in 0..cover.w {
                    let top = tops[px as usize];
                    let bottom = bottoms[px as usize];
                    let left = lefts[py as usize];
                    let right = rights[py as usize];
                    // The edge samples are medians over the 5 lines
                    // outside each edge, so for a locally smooth
                    // signal each anchor effectively sits 3 px beyond
                    // the near edge and 2 px beyond the far edge
                    // (the bottom/right sample lines cover
                    // cover.h .. cover.h+4, centered at cover.h + 2).
                    // Interpolating with weights measured from those
                    // anchor positions — instead of pretending the
                    // anchors lie exactly on the cover border — makes
                    // the fill pass through the true border values on
                    // linear gradients instead of sitting ~1.5
                    // slope-steps inside them, which is what made
                    // block borders visible as seams.
                    let tx = (px as f64 + 3.0) / (cover.w as f64 + 5.0);
                    let ty = (py as f64 + 3.0) / (cover.h as f64 + 5.0);
                    let base = ((py * cover.w + px) * 4) as usize;
                    for (c, slot) in [(0usize, 2usize), (1, 1), (2, 0)] {
                        let vertical = top[c] as f64 * (1.0 - ty) + bottom[c] as f64 * ty;
                        let horizontal = left[c] as f64 * (1.0 - tx) + right[c] as f64 * tx;
                        fill[base + slot] = ((vertical + horizontal) / 2.0).round() as u8;
                    }
                    fill[base + 3] = 255;
                }
            }
            let bg = BgFill::Gradient(fill);
            let avg = bg_average(&bg);
            (bg, avg)
        }
    };

    // --- text color: sample the ink inside the ORIGINAL block (not
    // the cover: the cover's ring is background by construction, and
    // anything in it — the previous block's descenders, a rule line —
    // must not enter the ink vote) ---
    let bg_at = |x: i32, y: i32| -> [u8; 3] { bg_color_at(&bg, cover, bg_rep, x, y) };
    let (bw, bh) = (bx1 - bx0, by1 - by0);
    let cells = (bw as usize) * (bh as usize);
    let mut mask = vec![false; cells];
    let mut colors = vec![[0u8; 3]; cells];
    let mut clear = vec![false; cells];
    for y in by0..by1 {
        for x in bx0..bx1 {
            let c = px_rgb(pixels, img_w, x, y);
            let b = bg_at(x, y);
            if color_dist_sq(c, b) >= INK_DISTANCE_SQ {
                let idx = ((y - by0) * bw + (x - bx0)) as usize;
                mask[idx] = true;
                colors[idx] = c;
                clear[idx] = contrast_ratio(c, b) >= MIN_CONTRAST;
            }
        }
    }
    // A foreign flat fill inside the block — a button disc a stray
    // OCR word dragged the rectangle across — is "ink" by the
    // distance rule and votes as one giant bucket, outvoting the
    // real glyphs (flat fill = one bucket; anti-aliased text =
    // many small ones). Exclude connected components that are far
    // too big and far too solid to be glyph strokes: area over a
    // line height squared with under a fifth of their pixels on
    // the boundary. Glyph components stay safe on both tests —
    // even a fat display glyph is well under the area bound, and
    // stroke-shaped ink is mostly boundary (a stroke a fifth of a
    // line height wide is ~40% boundary pixels; the measured disc
    // slice sat at ~14%).
    let excluded = flat_fill_mask(&mask, bw, bh, block.line_height.max(1));
    let mut candidates: Vec<[u8; 3]> = Vec::new();
    let mut candidates_clear: Vec<[u8; 3]> = Vec::new();
    for idx in 0..cells {
        if mask[idx] && !excluded[idx] {
            candidates.push(colors[idx]);
            if clear[idx] {
                candidates_clear.push(colors[idx]);
            }
        }
    }
    let readable_fallback = if relative_luminance(bg_rep) > LUMINANCE_BRANCH {
        [0, 0, 0]
    } else {
        [255, 255, 255]
    };
    // The vote, then — only when the winner itself fails the
    // contrast floor — a re-vote over the pixels that clear the
    // floor on their own. A winner below the floor is more likely
    // a foreign surface that outvoted the glyphs (a button fill at
    // 1.35:1 once flipped a whole line to pure white) than the
    // line's own ink; the glyphs are still in the candidate set,
    // just outnumbered. When the first winner passes, nothing
    // changes at all, and when the re-vote finds nothing the
    // fallback takes over exactly as before.
    let passing = |cands: &[[u8; 3]]| {
        mode_color(cands).and_then(|(candidate, _)| {
            (contrast_ratio(candidate, bg_rep) >= MIN_CONTRAST).then_some(candidate)
        })
    };
    // The re-vote needs a real body of pixels behind it: when
    // the "clear" set is just a handful of stray high-contrast
    // pixels (an icon's bright edge, a frame line) it must not
    // adopt the whole line just because the line's own glyphs
    // all sit below the floor. A genuine rescue looks different:
    // the clear set is the glyphs' own lit cores — a substantial
    // fraction of all the ink — even when a color gradient
    // spreads them thinly across buckets, so the gate is on the
    // clear set's total size, not the winning bucket's count.
    let rescue_floor = (candidates.len() / 10).max(24);
    let text_color = passing(&candidates)
        .or_else(|| {
            if candidates_clear.len() >= rescue_floor {
                passing(&candidates_clear)
            } else {
                None
            }
        })
        .unwrap_or(readable_fallback);

    Appearance { bg, text_color }
}

/// The flat-fill exclusion mask for `analyze`: pixels belonging to
/// a connected ink component (4-connectivity) whose area exceeds
/// `line_height` squared while under a fifth of its pixels touch
/// the component boundary. See the call site for the rationale.
fn flat_fill_mask(mask: &[bool], w: i32, h: i32, line_height: i32) -> Vec<bool> {
    if w <= 0 || h <= 0 {
        return Vec::new();
    }
    let cells = (w as usize) * (h as usize);
    let mut excluded = vec![false; cells];
    if mask.len() != cells {
        return excluded;
    }
    let area_bound = (line_height as i64) * (line_height as i64);
    let mut visited = vec![false; cells];
    for start in 0..cells {
        if !mask[start] || visited[start] {
            continue;
        }
        let mut stack = vec![start];
        visited[start] = true;
        let mut members: Vec<usize> = Vec::new();
        let mut boundary = 0usize;
        while let Some(idx) = stack.pop() {
            members.push(idx);
            let (xx, yy) = ((idx % (w as usize)) as i32, (idx / (w as usize)) as i32);
            let mut on_boundary = false;
            for (nx, ny) in [(xx - 1, yy), (xx + 1, yy), (xx, yy - 1), (xx, yy + 1)] {
                if nx < 0 || ny < 0 || nx >= w || ny >= h {
                    on_boundary = true;
                    continue;
                }
                let nidx = (ny as usize) * (w as usize) + nx as usize;
                if !mask[nidx] {
                    on_boundary = true;
                } else if !visited[nidx] {
                    visited[nidx] = true;
                    stack.push(nidx);
                }
            }
            if on_boundary {
                boundary += 1;
            }
        }
        if (members.len() as i64) > area_bound && boundary * 5 < members.len() {
            for idx in members {
                excluded[idx] = true;
            }
        }
    }
    excluded
}

/// The background color at one capture pixel under a fill computed
/// for `origin` (the block or cover the fill was built for). Points
/// outside a gradient fill compare against `rep`, the fill's average,
/// instead of indexing out of range.
fn bg_color_at(bg: &BgFill, origin: &Block, rep: [u8; 3], x: i32, y: i32) -> [u8; 3] {
    match bg {
        BgFill::Flat(color) => *color,
        BgFill::Gradient(fill) => {
            let (lx, ly) = (x - origin.x, y - origin.y);
            if lx < 0 || ly < 0 || lx >= origin.w || ly >= origin.h {
                return rep;
            }
            let idx = ((ly * origin.w + lx) * 4) as usize;
            [fill[idx + 2], fill[idx + 1], fill[idx]]
        }
    }
}

/// One representative color for a fill: the color itself for a flat
/// fill, the average for a gradient.
pub fn bg_average(bg: &BgFill) -> [u8; 3] {
    match bg {
        BgFill::Flat(color) => *color,
        BgFill::Gradient(fill) => {
            let (mut sr, mut sg, mut sb) = (0u64, 0u64, 0u64);
            for chunk in fill.chunks_exact(4) {
                sb += chunk[0] as u64;
                sg += chunk[1] as u64;
                sr += chunk[2] as u64;
            }
            let n = (fill.len() / 4) as u64;
            if n == 0 {
                return [0, 0, 0];
            }
            [
                ((sr + n / 2) / n) as u8,
                ((sg + n / 2) / n) as u8,
                ((sb + n / 2) / n) as u8,
            ]
        }
    }
}

fn color_dist_sq(a: [u8; 3], b: [u8; 3]) -> i32 {
    let dr = a[0] as i32 - b[0] as i32;
    let dg = a[1] as i32 - b[1] as i32;
    let db = a[2] as i32 - b[2] as i32;
    dr * dr + dg * dg + db * db
}

/// The dominant ink color inside one line rectangle, judged against
/// the parent block's background fill (the same ink rule as
/// `analyze`: pixels at least INK_DISTANCE_SQ away from the local
/// background, mode bucket wins). None when the line holds no ink.
fn dominant_ink_color(
    pixels: &[u8],
    img_w: i32,
    img_h: i32,
    line: &OcrLine,
    bg: &BgFill,
    bg_origin: &Block,
    bg_rep: [u8; 3],
) -> Option<[u8; 3]> {
    let x0 = line.x.max(0);
    let y0 = line.y.max(0);
    let x1 = (line.x as i64 + line.w as i64).min(img_w as i64) as i32;
    let y1 = (line.y as i64 + line.h as i64).min(img_h as i64) as i32;
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    // Weighted vote: each ink pixel votes with its squared distance
    // from the local background. A plain count lets background texture
    // outvote sparse glyphs — on a hairline-striped page, stripe pixels
    // and gradient-interpolation leftovers are "ink" by the distance
    // rule but sit barely past the threshold, while glyph cores sit
    // ~50x further out. Weighting by distance restores the glyphs'
    // majority without changing solid-color cases (one bucket, uniform
    // weights). The winning color must also stand clear of the
    // background representative; a winner hugging the background is
    // texture noise, not ink, and yields None (no split).
    use std::collections::HashMap;
    let mut buckets: HashMap<(u8, u8, u8), ([u64; 3], u64, u64)> = HashMap::new();
    for y in y0..y1 {
        for x in x0..x1 {
            let c = px_rgb(pixels, img_w, x, y);
            let b = bg_color_at(bg, bg_origin, bg_rep, x, y);
            let d = color_dist_sq(c, b);
            if d >= INK_DISTANCE_SQ {
                let key = (c[0] >> 3, c[1] >> 3, c[2] >> 3);
                let e = buckets.entry(key).or_insert(([0; 3], 0, 0));
                e.0[0] += c[0] as u64;
                e.0[1] += c[1] as u64;
                e.0[2] += c[2] as u64;
                e.1 += 1;
                e.2 += d as u64;
            }
        }
    }
    let best = buckets.values().max_by_key(|e| e.2)?;
    let n = best.1;
    let color = [
        (best.0[0] / n) as u8,
        (best.0[1] / n) as u8,
        (best.0[2] / n) as u8,
    ];
    if color_dist_sq(color, bg_rep) < INK_DISTANCE_SQ {
        return None;
    }
    Some(color)
}

/// Split geometric blocks wherever consecutive member lines change
/// ink color materially (a blue heading merged into a white paragraph
/// by the geometry rules, a link-colored line inside body text, ...).
///
/// `group_lines` is geometry-only, so such lines share one block and
/// one voted text color — the majority ink wins and the colored line
/// renders in the majority's color (measured on a real Steam page: a
/// blue heading over a white body voted 75,932 white px against
/// 10,235 blue px and rendered white). Splitting at the color change
/// gives each run its own vote, so each keeps its sampled color.
/// Lines whose dominant colors are merely shades of one another stay
/// merged. Blocks with fewer than two member lines, and malformed
/// pixel input, pass through unchanged.
pub fn split_blocks_by_line_color(
    pixels: &[u8],
    img_w: i32,
    img_h: i32,
    lines: &[OcrLine],
    blocks: Vec<Block>,
) -> Vec<Block> {
    if img_w <= 0 || img_h <= 0 || pixels.len() != (img_w as usize) * (img_h as usize) * 4 {
        return blocks;
    }
    // Membership is the exact partition `group_lines` used: blocks
    // and groups are parallel, so block i's members are group i's
    // lines. Rectangle containment is NOT a substitute — a merged
    // block's box can fully contain a line that grouping assigned
    // to a neighbouring block (a short action row level with the
    // paragraph's last line, inside its wide box). Containment
    // claimed such a line for the paragraph, and the block that
    // lost its only line then passed through whole as a fallback:
    // the line rendered twice. If the blocks are not exactly
    // `group_lines`' output for these lines, keep them untouched
    // rather than guess at membership.
    let groups = sorted_line_groups(lines);
    if groups.len() != blocks.len()
        || groups
            .iter()
            .zip(&blocks)
            .any(|(group, block)| make_block(group) != *block)
    {
        return blocks;
    }

    let mut out: Vec<Block> = Vec::new();
    for (block, members) in blocks.iter().zip(&groups) {
        if members.len() < 2 {
            out.push(block.clone());
            continue;
        }
        let base = analyze_block(pixels, img_w, img_h, block);
        let bg_rep = bg_average(&base.bg);
        let colors: Vec<Option<[u8; 3]>> = members
            .iter()
            .map(|l| dominant_ink_color(pixels, img_w, img_h, l, &base.bg, block, bg_rep))
            .collect();
        // Consecutive runs anchored on each run's first measured
        // color (anchoring prevents slow drift from chaining lines
        // into a run whose ends disagree). A line with no measurable
        // ink joins the current run and never starts a split.
        let mut runs: Vec<Vec<&OcrLine>> = vec![Vec::new()];
        let mut anchor: Option<[u8; 3]> = None;
        for (line, color) in members.iter().zip(colors.iter()) {
            if let Some(c) = color {
                match anchor {
                    None => anchor = Some(*c),
                    Some(a) if color_dist_sq(a, *c) > LINE_COLOR_SPLIT_DIST_SQ => {
                        runs.push(Vec::new());
                        anchor = Some(*c);
                    }
                    _ => {}
                }
            }
            runs.last_mut().unwrap().push(line);
        }
        if runs.len() == 1 {
            out.push(block.clone());
        } else {
            for run in &runs {
                out.push(make_block(run));
            }
        }
    }
    out
}

/// How many single-line rows a selection needs before it can count
/// as a list at all. Below this, per-block reproduction stays in
/// charge: a title plus a few short lines is a document fragment,
/// not a list.
const LIST_MIN_ROWS: usize = 6;

/// The outcome of [`plan_list_unification`]: one shared font size and
/// text color for the rows of a list-like selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListUnification {
    /// Font size (capture px, the `font_px_for` scale) every member
    /// row renders at.
    pub font_px: i32,
    /// Text color every member row renders in.
    pub text_color: [u8; 3],
    /// Membership per input block, parallel to the slices passed in.
    /// Non-members (multi-line blocks, rows far from the shared size)
    /// keep their own size and color.
    pub members: Vec<bool>,
}

/// Decide whether part of a selection is a list of similar
/// one-line rows — an app sidebar, a channel list, a menu — and if
/// so, how to render those rows uniformly.
///
/// Per-block reproduction copies each row's own sampled size and ink
/// color, which on a list means unread rows in large white, read
/// rows in smaller gray, plus a pixel or two of measurement jitter
/// per line: the translations come out ragged even though the
/// original list reads as one consistent column. When a group of
/// rows is list-like, its rows instead share the median row size
/// and the dominant row color. Anything that is not a row of the
/// list — a multi-line block, or a single line far above the shared
/// size such as a heading — keeps its own appearance, and non-list
/// selections are untouched (None). Background fills are not part
/// of the plan: each block keeps its own sampled background.
///
/// "List-like" is judged per spatial cluster, never for the
/// selection as a whole. An earlier version only counted rows
/// across the whole selection, so any screen full of one-line
/// blocks — a two-pane app window, a code editor, a data grid —
/// qualified, and every row was repainted in the single dominant
/// color (syntax colors flattened, a tooltip's dark text turned
/// light gray, a grid header's white text turned dark). A cluster
/// must now earn the plan on its own:
///
/// - one column: the rows' x-intervals form a single
///   overlap-connected group (a vertical gutter with no row
///   crossing it starts a new group);
/// - one surface: rows whose sampled background sits far from the
///   group's median background (a tooltip panel, a colored table
///   header) are excluded before anything else is judged;
/// - one rhythm: at least two thirds of the consecutive vertical
///   pitches sit within [2/3, 3/2] of the median pitch, and no two
///   rows share (nearly) the same height — a pitch of a quarter
///   line height or less means stacked cells of a grid row or
///   fragments of one wrapped line, never list rows;
/// - one palette: the rows' ink colors hold fewer than three
///   mutually distant saturated hues — syntax highlighting and
///   status colors carry meaning and are never flattened.
///
/// Inside a qualifying cluster the size rule is unchanged: rows
/// within ±1/3 of the cluster's median size are members, and the
/// cluster needs at least [`LIST_MIN_ROWS`] members forming at
/// least two thirds of its background-coherent rows. When several
/// clusters qualify, the one with the most members wins.
///
/// `text_colors` and `bg_colors` hold each block's sampled text
/// color and representative background color, parallel to `blocks`.
pub fn plan_list_unification(
    blocks: &[Block],
    text_colors: &[[u8; 3]],
    bg_colors: &[[u8; 3]],
) -> Option<ListUnification> {
    if blocks.len() != text_colors.len()
        || blocks.len() != bg_colors.len()
        || blocks.len() < LIST_MIN_ROWS
    {
        return None;
    }
    // A row is a single-line block: its height is one line height,
    // with slack for the union rect of a line's word boxes.
    let mut by_x: Vec<usize> = blocks
        .iter()
        .enumerate()
        .filter_map(|(i, b)| {
            (b.line_height > 0 && b.h > 0 && b.h * 2 <= b.line_height * 3).then_some(i)
        })
        .collect();
    if by_x.len() < LIST_MIN_ROWS {
        return None;
    }

    // Column clusters: sweep the rows by left edge; a row that
    // starts past the running right edge of everything before it
    // opens a new cluster (nothing bridges the gutter). A wide
    // banner row (a toolbar over two panes) can still bridge the
    // gutter in x — but the merged cluster then contains rows of
    // both panes, and panes whose rows share heights fail the
    // rhythm check in `plan_for_cluster`, so the bridge alone
    // never produces a plan.
    by_x.sort_by_key(|&i| blocks[i].x);
    let mut clusters: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    let mut right_edge = i32::MIN;
    for &i in &by_x {
        if !current.is_empty() && blocks[i].x > right_edge {
            clusters.push(std::mem::take(&mut current));
            right_edge = i32::MIN;
        }
        right_edge = right_edge.max(blocks[i].x + blocks[i].w);
        current.push(i);
    }
    if !current.is_empty() {
        clusters.push(current);
    }

    let mut best: Option<ListUnification> = None;
    let mut best_members = 0usize;
    for cluster in &clusters {
        let Some(plan) = plan_for_cluster(blocks, text_colors, bg_colors, cluster) else {
            continue;
        };
        let count = plan.members.iter().filter(|m| **m).count();
        if count > best_members {
            best_members = count;
            best = Some(plan);
        }
    }
    best
}

/// Judge one x-overlap cluster of rows as a candidate list and
/// build its unification plan. See `plan_list_unification` for the
/// rules; None when the cluster fails any of them.
fn plan_for_cluster(
    blocks: &[Block],
    text_colors: &[[u8; 3]],
    bg_colors: &[[u8; 3]],
    cluster: &[usize],
) -> Option<ListUnification> {
    if cluster.len() < LIST_MIN_ROWS {
        return None;
    }
    // One surface: drop rows whose background is far from the
    // cluster's median background (per-channel median, robust
    // against the outliers themselves). A gradient page still
    // coheres — its rows' averages sit close together — while a
    // foreign panel or a colored header row stands far off.
    let channel = |ch: usize| {
        let mut values: Vec<i32> = cluster.iter().map(|&i| bg_colors[i][ch] as i32).collect();
        median_px(&mut values)
    };
    let median_bg = [channel(0) as u8, channel(1) as u8, channel(2) as u8];
    let coherent: Vec<usize> = cluster
        .iter()
        .copied()
        .filter(|&i| color_dist_sq(bg_colors[i], median_bg) <= LINE_COLOR_SPLIT_DIST_SQ)
        .collect();
    if coherent.len() < LIST_MIN_ROWS {
        return None;
    }
    // One rhythm: consecutive pitches of the y-sorted rows must
    // clear a quarter line height (no two rows at the same height,
    // allowing a few px of OCR jitter — grid cells and wrapped-line
    // fragments sit side by side, list rows never do) and mostly
    // uniform.
    let mut by_y = coherent.clone();
    by_y.sort_by_key(|&i| blocks[i].y);
    let mut pitches: Vec<i32> = by_y
        .windows(2)
        .map(|w| blocks[w[1]].y - blocks[w[0]].y)
        .collect();
    if by_y
        .windows(2)
        .any(|w| (blocks[w[1]].y - blocks[w[0]].y) * 4 <= blocks[w[0]].line_height)
    {
        return None;
    }
    let median_pitch = median_px(&mut pitches);
    if median_pitch <= 0 {
        return None;
    }
    let in_rhythm = pitches
        .iter()
        .filter(|&&p| p * 3 >= median_pitch * 2 && p * 2 <= median_pitch * 3)
        .count();
    if in_rhythm * 3 < pitches.len() * 2 {
        return None;
    }
    // One palette: three or more mutually distant saturated ink
    // colors mean the colors carry meaning (syntax highlighting,
    // status hues) and must survive untouched.
    let colors: Vec<[u8; 3]> = coherent.iter().map(|&i| text_colors[i]).collect();
    if has_diverse_saturated_colors(&colors) {
        return None;
    }
    // The shared size is the coherent rows' median; rows cluster
    // around it. A row outside ±1/3 of the median (a heading among
    // rows, say) is not part of the list's rhythm and stays exempt.
    let mut row_sizes: Vec<i32> = coherent
        .iter()
        .map(|&i| font_px_for(blocks[i].line_height))
        .collect();
    let median = median_px(&mut row_sizes);
    let member_idx: Vec<usize> = coherent
        .iter()
        .copied()
        .filter(|&i| {
            let px = font_px_for(blocks[i].line_height);
            px * 3 >= median * 2 && px * 3 <= median * 4
        })
        .collect();
    // The members must BE the list: at least the minimum row count
    // on their own, and at least two thirds of the coherent rows.
    if member_idx.len() < LIST_MIN_ROWS || member_idx.len() * 3 < coherent.len() * 2 {
        return None;
    }
    let mut member_sizes: Vec<i32> = member_idx
        .iter()
        .map(|&i| font_px_for(blocks[i].line_height))
        .collect();
    let font_px = median_px(&mut member_sizes);
    let member_colors: Vec<[u8; 3]> = member_idx.iter().map(|&i| text_colors[i]).collect();
    let (text_color, _) = mode_color(&member_colors)?;
    let mut members = vec![false; blocks.len()];
    for &i in &member_idx {
        members[i] = true;
    }
    Some(ListUnification {
        font_px,
        text_color,
        members,
    })
}

/// Whether a set of ink colors carries at least three mutually
/// distant saturated hues. Saturation is the channel spread: grays
/// and near-grays (read/unread shades, dimmed entries) stay under
/// ~35, while syntax and status colors — including the darker
/// shades light themes use — reach 40 and beyond. Two vivid hues
/// still pass — a list may pair an accent color with a warning
/// color — three independent hues are content, not styling.
fn has_diverse_saturated_colors(colors: &[[u8; 3]]) -> bool {
    let saturated: Vec<[u8; 3]> = colors
        .iter()
        .copied()
        .filter(|c| c[0].max(c[1]).max(c[2]) as i32 - c[0].min(c[1]).min(c[2]) as i32 >= 40)
        .collect();
    // The question is exactly "does a pairwise-distant triple
    // exist", so check triples directly: any greedy collection is
    // order-sensitive (an intermediate shade collected early can
    // block two genuinely distant hues behind it). The saturated
    // set of one cluster is small, so the cubic scan is cheap and
    // it exits at the first triple found.
    let n = saturated.len();
    for i in 0..n {
        for j in i + 1..n {
            if color_dist_sq(saturated[i], saturated[j]) <= LINE_COLOR_SPLIT_DIST_SQ {
                continue;
            }
            for k in j + 1..n {
                if color_dist_sq(saturated[i], saturated[k]) > LINE_COLOR_SPLIT_DIST_SQ
                    && color_dist_sq(saturated[j], saturated[k]) > LINE_COLOR_SPLIT_DIST_SQ
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Median of a non-empty slice of pixel sizes; for an even count the
/// two middle values are averaged, matching `make_block`'s median.
fn median_px(values: &mut [i32]) -> i32 {
    values.sort_unstable();
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        values[mid]
    } else {
        (values[mid - 1] + values[mid]) / 2
    }
}

/// WCAG relative luminance of an sRGB color.
pub fn relative_luminance(rgb: [u8; 3]) -> f64 {
    fn linear(channel: u8) -> f64 {
        let c = channel as f64 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * linear(rgb[0]) + 0.7152 * linear(rgb[1]) + 0.0722 * linear(rgb[2])
}

/// WCAG contrast ratio between two colors (1.0 ..= 21.0).
pub fn contrast_ratio(a: [u8; 3], b: [u8; 3]) -> f64 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    let (light, dark) = if la >= lb { (la, lb) } else { (lb, la) };
    (light + 0.05) / (dark + 0.05)
}

/// The LAST stage of the fit rule (all values in capture px), kept as
/// the safety net below `scale_fitting_height` and the sideways
/// expansion: prefer the largest font scale whose fully-displayed text
/// does not run into the next block below; if even the floor scale
/// collides, keep the floor and let it overlap — the full text always
/// wins over exact layout.
///
/// `measured` holds (scale_percent, needed_height_px) pairs ordered
/// from 100 down to the floor. The window height is max(block_h,
/// needed). Returns (scale_percent, window_height_px).
pub fn choose_fit(
    measured: &[(i32, i32)],
    block_top: i32,
    block_h: i32,
    next_top: Option<i32>,
) -> (i32, i32) {
    if measured.is_empty() {
        return (100, block_h);
    }
    let height_of = |needed: i32| needed.max(block_h);
    if let Some(next) = next_top {
        // The window may always be as tall as the original block: only
        // GROWTH beyond the original bottom is subject to the collision
        // limit. (Shrinking the font cannot fix a pre-existing overlap,
        // and must not trigger when nothing grows.)
        let allowed = block_h.max(next - block_top);
        for &(scale, needed) in measured {
            let height = height_of(needed);
            if height <= allowed {
                return (scale, height);
            }
        }
        let &(scale, needed) = measured.last().unwrap();
        return (scale, height_of(needed));
    }
    let &(scale, needed) = measured.first().unwrap();
    (scale, height_of(needed))
}

/// The fit rule's first stage: the largest font scale whose text,
/// wrapped at the block's ORIGINAL width, needs no more than the
/// block's own height — no downward growth at all. `measured` holds
/// (scale_percent, needed_height_px) pairs ordered largest scale
/// first. None when even the floor scale overflows the block height;
/// the caller then tries sideways expansion before growing downward.
pub fn scale_fitting_height(measured: &[(i32, i32)], block_h: i32) -> Option<i32> {
    measured
        .iter()
        .find(|&&(_, needed)| needed <= block_h)
        .map(|&(scale, _)| scale)
}

/// Which side a block window may grow sideways toward, and by how
/// much: the side with more room wins (ties go right, the reading
/// direction). The rooms are the distances from the block's edges to
/// the effective bounds (captured image ∩ virtual screen), already
/// computed by the caller. None when neither side has any room.
pub fn expansion_side(room_left: i32, room_right: i32) -> Option<(bool, i32)> {
    let room_left = room_left.max(0);
    let room_right = room_right.max(0);
    if room_left == 0 && room_right == 0 {
        None
    } else if room_left > room_right {
        Some((true, room_left))
    } else {
        Some((false, room_right))
    }
}

/// Widths to try for sideways expansion, narrowest first: the block
/// width grown toward `block_w + max_extra` in even steps, always
/// ending exactly at the cap. Empty when there is no room to grow.
pub fn candidate_widths(block_w: i32, max_extra: i32) -> Vec<i32> {
    const STEPS: i32 = 8;
    if block_w <= 0 || max_extra <= 0 {
        return Vec::new();
    }
    let mut widths = Vec::new();
    for step in 1..=STEPS {
        let extra = ((max_extra as i64 * step as i64) / STEPS as i64) as i32;
        let width = block_w + extra.max(1);
        if widths.last() != Some(&width) {
            widths.push(width);
        }
    }
    widths
}

/// The sideways stage's pick: the narrowest candidate width whose
/// text, wrapped at that width (measured at the floor scale), fits
/// the block's own height. `measured` holds (width_px,
/// needed_height_px) pairs ordered narrowest first. None when even
/// the widest candidate overflows — downward growth is then the only
/// remaining option.
pub fn choose_wide_width(measured: &[(i32, i32)], block_h: i32) -> Option<i32> {
    measured
        .iter()
        .find(|&&(_, needed)| needed <= block_h)
        .map(|&(width, _)| width)
}

/// Smallest font size (capture px = physical px) a block window will
/// use.
pub const MIN_FONT_PX: i32 = 10;

/// Font size in capture px estimated from a block's line height:
/// word rectangles hug the glyphs, so the line height is the best
/// available estimate of the original font size. The whole pipeline
/// runs in physical pixels (the process is per-monitor DPI aware), so
/// no scale conversion happens here anymore.
pub fn font_px_for(line_height_capture: i32) -> i32 {
    line_height_capture.max(MIN_FONT_PX)
}

/// How far the background cover grows above a block, as a fraction of
/// the line height: ascenders and diacritics overshoot the OCR
/// word-rectangle union upward by up to roughly a quarter of the line
/// height, and any overshoot left uncovered stays visible as the
/// original English peeking out above the translation.
pub const COVER_PAD_TOP_DIVISOR: i32 = 4;
/// The cover's growth below a block: word rectangles already include
/// descenders, so this is only insurance against the same overshoot.
pub const COVER_PAD_BOTTOM_DIVISOR: i32 = 10;
/// Absolute clamps for the cover pads, in capture px.
pub const COVER_PAD_TOP_MIN: i32 = 2;
pub const COVER_PAD_TOP_MAX: i32 = 12;
pub const COVER_PAD_BOTTOM_MIN: i32 = 1;
pub const COVER_PAD_BOTTOM_MAX: i32 = 6;

/// The rectangle the background repaint must cover for `block`: the
/// block's own rectangle grown upward and downward so glyph parts
/// outside the OCR rectangles (ascenders, diacritics, anti-aliasing
/// fringes) are hidden too. Only the cover grows — the text layout
/// stays anchored to the original rectangle.
///
/// The growth is capped so the cover never crosses into the previous
/// block's rectangle (`prev_bottom`, in capture coordinates), never
/// crosses the next block's top (`next_top`), and never leaves the
/// captured image. There is deliberately no horizontal growth: word
/// rectangles are horizontally accurate in practice, and side growth
/// is what could swallow a neighbouring column.
pub fn cover_rect(
    block: &Block,
    prev_bottom: Option<i32>,
    next_top: Option<i32>,
    img_w: i32,
    img_h: i32,
) -> Block {
    let mut pad_top = (block.line_height / COVER_PAD_TOP_DIVISOR)
        .clamp(COVER_PAD_TOP_MIN, COVER_PAD_TOP_MAX)
        .min(block.y.max(0));
    if let Some(prev) = prev_bottom {
        pad_top = pad_top.min((block.y - prev).max(0));
    }
    let block_bottom = block.y + block.h;
    let mut pad_bottom = (block.line_height / COVER_PAD_BOTTOM_DIVISOR)
        .clamp(COVER_PAD_BOTTOM_MIN, COVER_PAD_BOTTOM_MAX)
        .min((img_h - block_bottom).max(0));
    if let Some(next) = next_top {
        pad_bottom = pad_bottom.min((next - block_bottom).max(0));
    }
    Block {
        x: block.x,
        y: block.y - pad_top,
        w: block.w,
        h: block.h + pad_top + pad_bottom,
        text: block.text.clone(),
        line_height: block.line_height,
    }
    .clamped_to_image(img_w, img_h)
}

/// The sideways limits that bound [`extend_cover_to_ink`] for one
/// block: on each side, the nearest edge among the row-band
/// neighbours that may not be painted over —
///
/// - the other blocks (kept and content-filter-skipped alike; the
///   block itself, at `self_index` in `others`, is excluded),
/// - the words the OCR intake cleanup dropped as icons (a toolbar
///   logo read as "A"): known icon territory whose pixels are
///   original screen content, exactly like a skipped block,
/// - the non-word ink clusters beside the block (icons that never
///   became words at all).
///
/// This computation is shared by the production pipeline and the
/// verification probe on purpose: the two once folded these sets
/// by hand in two places, the probe's copy gained the dropped-word
/// folding the production copy lacked, and a logo the probe proved
/// protected was painted over on the real screen. One function,
/// called from both, cannot drift that way again; the unit tests
/// pin the folding itself.
pub fn sideways_limits(
    block: &Block,
    others: &[Block],
    self_index: usize,
    dropped: &[crate::ocr::OcrWord],
    obstacles: &[Block],
) -> (Option<i32>, Option<i32>) {
    let in_band = |y: i32, h: i32| y < block.y + block.h && block.y < y + h;
    let mut left_limit: Option<i32> = None;
    let mut right_limit: Option<i32> = None;
    let mut fold = |x: i32, w: i32| {
        if x + w <= block.x {
            left_limit = Some(left_limit.map_or(x + w, |l| l.max(x + w)));
        } else if x >= block.x + block.w {
            right_limit = Some(right_limit.map_or(x, |r| r.min(x)));
        }
    };
    for (j, o) in others.iter().enumerate() {
        if j != self_index && in_band(o.y, o.h) {
            fold(o.x, o.w);
        }
    }
    for d in dropped {
        if in_band(d.y, d.h) {
            fold(d.x, d.w);
        }
    }
    for o in obstacles {
        if in_band(o.y, o.h) {
            fold(o.x, o.w);
        }
    }
    (left_limit, right_limit)
}

/// Per-channel vertical step at which a pixel counts as a glyph
/// edge for the cover extension scan. A glyph steps from background
/// to ink within a pixel or two (a step of ~200 per channel); a
/// smooth gradient steps by a unit or two per row and a hairline
/// rule by a few dozen, so both stay below this and are never
/// chased by the scan.
const EXT_EDGE_STEP: i32 = 80;
/// How far past a cover side edge the extension scan may walk, as a
/// multiple of the line height. Losing a whole trailing word to the
/// OCR rectangles costs well under one line height in practice; two
/// is a generous cap that still cannot wander across a layout.
const EXT_MAX_LINE_HEIGHTS: i32 = 2;

/// Grow `cover` sideways so it also hides original glyphs that the
/// OCR word rectangles lost entirely.
///
/// Measured cause (sample Q, synthetic diacritics): WinRT OCR
/// returned only fragments of the line "The tall glyphs Á Ð Þ Ł Ą Ę
/// rise high" — the words "rise"/"high" have no rectangles at all,
/// so the block rectangle (the union of the line rectangles) ended
/// mid-"high" and the final "h" stayed fully visible right of the
/// cover. No fixed pad can size for a lost word; only the captured
/// pixels know where the line's ink actually ends.
///
/// The scan walks outward from each side edge of the cover, within
/// the block's own rows. It is seeded by glyph-edge pixels just
/// inside the edge (something must actually be leaking across it)
/// and follows ink columns whose edge rows stay within a quarter
/// line height of the rows seen so far, crossing blank gaps of up
/// to half a line height (word spaces) but no more. It stops at
/// `left_limit`/`right_limit` (the nearest vertically-overlapping
/// neighbour block on that side), at the image bounds, and after
/// `EXT_MAX_LINE_HEIGHTS` line heights. The result feeds
/// `analyze_cover` like any other cover: the widened ring's
/// background is sampled and reconstructed the same way, and the
/// text color still votes on the original block only.
pub fn extend_cover_to_ink(
    pixels: &[u8],
    img_w: i32,
    img_h: i32,
    block: &Block,
    cover: &Block,
    left_limit: Option<i32>,
    right_limit: Option<i32>,
) -> Block {
    if img_w <= 0
        || img_h <= 0
        || pixels.len() != (img_w as usize) * (img_h as usize) * 4
        || block.w <= 0
        || block.h <= 0
        || cover.w <= 0
        || cover.h <= 0
    {
        return cover.clone();
    }
    let row0 = block.y.clamp(0, img_h);
    let row1 = (block.y + block.h).clamp(row0, img_h);
    if row1 <= row0 {
        return cover.clone();
    }
    let rows = (row1 - row0) as usize;

    // Glyph edge: the pixel steps away from a vertical neighbour by
    // more than EXT_EDGE_STEP in at least one channel.
    let edge_ink = |x: i32, y: i32| -> bool {
        if x < 0 || x >= img_w {
            return false;
        }
        let c = px_rgb(pixels, img_w, x, y);
        let steps_from =
            |o: [u8; 3]| (0..3).any(|i| (c[i] as i32 - o[i] as i32).abs() > EXT_EDGE_STEP);
        (y > 0 && steps_from(px_rgb(pixels, img_w, x, y - 1)))
            || (y + 1 < img_h && steps_from(px_rgb(pixels, img_w, x, y + 1)))
    };
    let ink_rows = |x: i32, out: &mut [bool]| {
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = edge_ink(x, row0 + i as i32);
        }
    };

    let lh = block.line_height.max(1);
    let gap_tol = (lh / 2).max(8);
    let row_tol = (lh / 4).max(4);
    let max_ext = lh * EXT_MAX_LINE_HEIGHTS;

    // Walk one side. `edge` is the cover's current edge on that side
    // (exclusive right / inclusive left), `hard` the furthest edge
    // position allowed, `dir` +1 for right, -1 for left. Returns the
    // new edge position (unchanged when nothing leaks).
    let walk = |edge: i32, hard: i32, dir: i32| -> i32 {
        // Seed rows: glyph edges in the 8 columns just inside.
        let mut active = vec![false; rows];
        let mut col = vec![false; rows];
        let mut seeded = false;
        for k in 0..8 {
            let x = if dir > 0 { edge - 1 - k } else { edge + k };
            if x < 0 || x >= img_w {
                continue;
            }
            ink_rows(x, &mut col);
            for i in 0..rows {
                if col[i] {
                    active[i] = true;
                    seeded = true;
                }
            }
        }
        if !seeded {
            return edge;
        }
        // Rows reachable from the active set within row_tol.
        let dilate = |active: &[bool]| -> Vec<bool> {
            let mut out = vec![false; rows];
            for i in 0..rows {
                if active[i] {
                    let lo = (i as i32 - row_tol).max(0) as usize;
                    let hi = (i as i32 + row_tol).min(rows as i32 - 1) as usize;
                    for slot in &mut out[lo..=hi] {
                        *slot = true;
                    }
                }
            }
            out
        };
        let mut reach = dilate(&active);
        let mut last_ink: Option<i32> = None;
        let mut gap = 0;
        // The first column outside the cover: the right edge is
        // exclusive, the left edge is inclusive.
        let mut x = if dir > 0 { edge } else { edge - 1 };
        while (dir > 0 && x < hard) || (dir < 0 && x >= hard) {
            ink_rows(x, &mut col);
            let accepted = (0..rows).any(|i| col[i] && reach[i]);
            if accepted {
                last_ink = Some(x);
                gap = 0;
                for i in 0..rows {
                    if col[i] {
                        active[i] = true;
                    }
                }
                reach = dilate(&active);
            } else {
                gap += 1;
                if gap > gap_tol {
                    break;
                }
            }
            x += dir;
        }
        match last_ink {
            // One column of margin past the last ink column.
            Some(l) if dir > 0 => (l + 2).min(hard).max(edge),
            Some(l) => (l - 1).max(hard).min(edge),
            None => edge,
        }
    };

    let right_edge = cover.x + cover.w;
    let right_hard = right_limit
        .unwrap_or(img_w)
        .min(img_w)
        .min(right_edge + max_ext)
        .max(right_edge);
    let new_right = walk(right_edge, right_hard, 1);
    let left_hard = left_limit
        .unwrap_or(0)
        .max(0)
        .max(cover.x - max_ext)
        .min(cover.x);
    let new_left = walk(cover.x, left_hard, -1);

    if new_left == cover.x && new_right == right_edge {
        return cover.clone();
    }
    Block {
        x: new_left,
        w: new_right - new_left,
        ..cover.clone()
    }
    .clamped_to_image(img_w, img_h)
}

/// How far beyond a block's sides the non-word ink scan looks, in
/// line heights (plus a flat margin): an icon sharing the block's
/// row band typically sits within a button's width of the text.
const ICON_SCAN_REACH_LH: i32 = 4;
const ICON_SCAN_REACH_FLAT: i32 = 32;

/// One connected cluster of non-word ink found near a block, with
/// the pixel statistics the icon tests judge it by.
struct InkCluster {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    ink: usize,
    top_share: f64,
    sat_ink: usize,
    /// Per-sector saturated-ink counts behind `sat_ink`.
    sectors: [usize; 12],
    /// Saturated ink and hue arc re-measured with the ink that
    /// continues the cluster into the vertical scan margin (see
    /// the extension pass in `non_word_ink_clusters`). Only the
    /// multicolor test reads these.
    sat_ink_full: usize,
    hue_arc_full: i32,
    /// Ink pixels with at least one 4-neighbor outside the
    /// component (non-ink or outside the scan region).
    boundary: usize,
}

/// Find the ink near `block` that belongs to no OCR word — the
/// icons sharing its row band — and sort it into the two kinds of
/// protection the caller applies:
///
/// - **strips**: clusters fully inside the block's own x-span, in
///   the gaps between its words (a slashed bell between "main" and
///   "Full access"). The block's cover repaints its whole span, so
///   without a strip the icon is erased by the background fill. The
///   caller repaints the strip with the original pixels instead.
/// - **obstacles**: clusters beside the block, inside its row band
///   (a microphone past the last word, a branch icon before the
///   first, a button disc, a multicolor logo). The caller bounds
///   the cover extension and the fit rule's growth by them, the
///   same way blocks the content filter skipped already bound
///   growth: their pixels are original screen content.
///
/// A cluster only qualifies when it looks like an icon rather than
/// text ink, by any of three tests:
/// - multicolor (a gradient logo): its saturated ink spans a
///   hue arc of >= 6 sectors — real glyph ink, even gradient
///   gold, stays inside one hue family. The hue stats are the
///   margin-extended ones (`sat_ink_full`/`hue_arc_full`): an
///   icon taller than the line keeps part of its colors in the
///   rows above and below the scan region;
/// - flat fill (a button disc): one bucket is at least 80% of its
///   ink and the ink area exceeds a line height squared —
///   glyph-shaped ink is strokes, never a solid slab that big;
/// - unconnected and compact: no chain of sub-0.6-line-height
///   gaps links the cluster to any word rectangle (see the flow
///   computation in the body), its bbox is within 2.5 x 2 line
///   heights, and it carries enough ink to be a drawn shape
///   rather than noise specks. Text the OCR lost (the case
///   `extend_cover_to_ink` exists for) chains glyph-by-glyph to
///   the surviving words at word and letter spacing, so lost
///   words never qualify and are never protected from the
///   extension that hides them; UI icons sit in padded gaps no
///   chain crosses.
///
/// Pixels inside any word rectangle (of any line) or inside any
/// other block's rectangle never count as ink here: they are
/// accounted for by their owners. Clusters straddling the block's
/// span edge are ignored — a fringe glued to an icon is ambiguous,
/// and both protections need a clean inside/outside answer.
///
/// `bg`/`bg_origin`/`bg_rep` are the block's background as sampled
/// from its unextended cover; ink is judged against it with the
/// same distance rule as `analyze`. Rectangles come back as
/// rect-only blocks (empty text, the block's line height).
pub fn non_word_ink_clusters(
    pixels: &[u8],
    img_w: i32,
    img_h: i32,
    block: &Block,
    bg: &BgFill,
    bg_origin: &Block,
    bg_rep: [u8; 3],
    words: &[crate::ocr::OcrWord],
    others: &[Block],
) -> (Vec<Block>, Vec<Block>) {
    let none = (Vec::new(), Vec::new());
    if img_w <= 0
        || img_h <= 0
        || pixels.len() != (img_w as usize) * (img_h as usize) * 4
        || block.w <= 0
        || block.h <= 0
    {
        return none;
    }
    let lh = block.line_height.max(1);
    let reach = lh * ICON_SCAN_REACH_LH + ICON_SCAN_REACH_FLAT;
    let (sx0, sx1) = (
        (block.x - reach).max(0),
        (block.x + block.w + reach).min(img_w),
    );
    let (sy0, sy1) = (block.y.max(0), (block.y + block.h).min(img_h));
    if sx1 <= sx0 || sy1 <= sy0 {
        return none;
    }
    let sw = (sx1 - sx0) as usize;
    let sh = (sy1 - sy0) as usize;

    // Words and other blocks that intersect the scan region: their
    // pixels are owned, never icon ink.
    let owned_words: Vec<&crate::ocr::OcrWord> = words
        .iter()
        .filter(|w| w.x < sx1 && sx0 < w.x + w.w && w.y < sy1 && sy0 < w.y + w.h)
        .collect();
    let owned_blocks: Vec<&Block> = others
        .iter()
        .filter(|b| {
            !(b.x == block.x && b.y == block.y && b.w == block.w && b.h == block.h)
                && b.x < sx1
                && sx0 < b.x + b.w
                && b.y < sy1
                && sy0 < b.y + b.h
        })
        .collect();
    let owned = |x: i32, y: i32| {
        owned_words
            .iter()
            .any(|w| x >= w.x && x < w.x + w.w && y >= w.y && y < w.y + w.h)
            || owned_blocks
                .iter()
                .any(|b| x >= b.x && x < b.x + b.w && y >= b.y && y < b.y + b.h)
    };

    // Ink mask over the scan region.
    let mut mask = vec![false; sw * sh];
    for yy in 0..sh {
        for xx in 0..sw {
            let (x, y) = (sx0 + xx as i32, sy0 + yy as i32);
            if owned(x, y) {
                continue;
            }
            let c = px_rgb(pixels, img_w, x, y);
            let b = bg_color_at(bg, bg_origin, bg_rep, x, y);
            if color_dist_sq(c, b) >= INK_DISTANCE_SQ {
                mask[yy * sw + xx] = true;
            }
        }
    }

    // Connected components (4-connectivity) with per-cluster stats.
    use std::collections::HashMap;
    let mut label = vec![-1i32; sw * sh];
    let mut clusters: Vec<InkCluster> = Vec::new();
    for start in 0..sw * sh {
        if !mask[start] || label[start] >= 0 {
            continue;
        }
        let id = clusters.len() as i32;
        let mut stack = vec![start];
        label[start] = id;
        let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        let mut buckets: HashMap<u32, usize> = HashMap::new();
        let mut sectors = [0usize; 12];
        let mut sat_ink = 0usize;
        let mut boundary = 0usize;
        let mut ink = 0usize;
        while let Some(idx) = stack.pop() {
            let (xx, yy) = ((idx % sw) as i32, (idx / sw) as i32);
            let (x, y) = (sx0 + xx, sy0 + yy);
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
            ink += 1;
            let c = px_rgb(pixels, img_w, x, y);
            let key = ((c[0] as u32 >> 3) << 10) | ((c[1] as u32 >> 3) << 5) | (c[2] as u32 >> 3);
            *buckets.entry(key).or_default() += 1;
            if let Some(sec) = hue_sector(c) {
                sectors[sec] += 1;
                sat_ink += 1;
            }
            let mut on_boundary = false;
            for (nx, ny) in [(xx - 1, yy), (xx + 1, yy), (xx, yy - 1), (xx, yy + 1)] {
                if nx < 0 || ny < 0 || nx >= sw as i32 || ny >= sh as i32 {
                    on_boundary = true;
                    continue;
                }
                let nidx = (ny as usize) * sw + nx as usize;
                if !mask[nidx] {
                    on_boundary = true;
                } else if label[nidx] < 0 {
                    label[nidx] = id;
                    stack.push(nidx);
                }
            }
            if on_boundary {
                boundary += 1;
            }
        }
        let top = *buckets.values().max().unwrap_or(&0) as f64;
        clusters.push(InkCluster {
            x: x0,
            y: y0,
            w: x1 - x0 + 1,
            h: y1 - y0 + 1,
            ink,
            top_share: if ink > 0 { top / ink as f64 } else { 0.0 },
            sat_ink,
            sectors,
            sat_ink_full: sat_ink,
            hue_arc_full: hue_cover_arc(&sectors, sat_ink),
            boundary,
        });
    }

    // Hue evidence extension. A cluster's shape, flow and size
    // keep the numbers above — but an icon sharing the row band is
    // often a few pixels taller than the text line, and the rows
    // the scan region clips off can carry one of its hue families:
    // the measured app logo beside "4 Neon High" lost its red cap
    // rows above the line, its remaining ink read as a two-sector
    // arc, and the multicolor test never fired. So for the
    // multicolor test alone, each cluster's hue stats are extended
    // over the unowned ink that continues it a quarter line height
    // above and below the scan region, flood-filled from the
    // cluster's own edge rows and held within a couple of pixels
    // of the cluster's x-range (the clipped part of an icon aligns
    // in x with the part that was scanned). Extending the geometry
    // instead (scanning a taller region) was measured to re-judge
    // clusters that were already correct — a sidebar avatar
    // merged with the margin ink of the row above, chained to the
    // text flow, and lost the protection it had.
    let vmargin = (lh / 4).max(2);
    // What a margin pixel is for the flood: saturated ink (counts
    // toward the hue stats), unsaturated ink (conducts the flood
    // but counts nothing), or a stop (background / owned pixel).
    enum MarginPx {
        Hue(usize),
        Ink,
        Stop,
    }
    let margin_px = |x: i32, y: i32| -> MarginPx {
        if x < 0 || x >= img_w || y < 0 || y >= img_h || owned(x, y) {
            return MarginPx::Stop;
        }
        let c = px_rgb(pixels, img_w, x, y);
        let b = bg_color_at(bg, bg_origin, bg_rep, x, y);
        if color_dist_sq(c, b) < INK_DISTANCE_SQ {
            return MarginPx::Stop;
        }
        match hue_sector(c) {
            Some(sec) => MarginPx::Hue(sec),
            None => MarginPx::Ink,
        }
    };
    for (id, c) in clusters.iter_mut().enumerate() {
        let mut extra = [0usize; 12];
        let mut extra_sat = 0usize;
        let (fx0, fx1) = ((c.x - 2).max(0), (c.x + c.w + 2).min(img_w));
        for dir in [-1i32, 1i32] {
            let (edge_y, y_lo, y_hi) = if dir < 0 {
                (sy0, (sy0 - vmargin).max(0), sy0)
            } else {
                (sy1 - 1, sy1, (sy1 + vmargin).min(img_h))
            };
            if y_hi <= y_lo {
                continue;
            }
            let mut seen: std::collections::HashSet<(i32, i32)> = std::collections::HashSet::new();
            let mut stack: Vec<(i32, i32)> = Vec::new();
            for xx in 0..sw {
                if label[((edge_y - sy0) as usize) * sw + xx] == id as i32 {
                    let x = sx0 + xx as i32;
                    if x >= fx0 && x < fx1 && seen.insert((x, edge_y + dir)) {
                        stack.push((x, edge_y + dir));
                    }
                }
            }
            while let Some((x, y)) = stack.pop() {
                match margin_px(x, y) {
                    MarginPx::Hue(sec) => {
                        extra[sec] += 1;
                        extra_sat += 1;
                    }
                    MarginPx::Ink => {}
                    MarginPx::Stop => continue,
                }
                for (nx, ny) in [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)] {
                    if nx >= fx0 && nx < fx1 && ny >= y_lo && ny < y_hi && seen.insert((nx, ny)) {
                        stack.push((nx, ny));
                    }
                }
            }
        }
        if extra_sat > 0 {
            let mut full = c.sectors;
            for (i, e) in extra.iter().enumerate() {
                full[i] += e;
            }
            c.sat_ink_full = c.sat_ink + extra_sat;
            c.hue_arc_full = hue_cover_arc(&full, c.sat_ink_full);
        }
    }

    // Flow connection: a cluster belongs to the text flow when a
    // chain of sub-0.6-line-height horizontal gaps links it to a
    // word rectangle (each step between row-overlapping rects —
    // words or other clusters). Text the OCR lost entirely is
    // exactly that: its first glyph sits at word spacing from the
    // last surviving word and each next glyph at letter spacing,
    // so the whole lost word chains to the text. An icon sits in
    // a padded gap no chain crosses. Judging each cluster's own
    // gap alone would misread a lost word's later glyphs (their
    // distance to the nearest word grows with every letter) as
    // separated icons and shield them from the cover extension
    // that exists to hide them.
    let x_gap = |a: (i32, i32, i32, i32), b: (i32, i32, i32, i32)| -> i32 {
        // (x, y, w, h) boxes; i32::MAX when the rows do not overlap.
        if a.1 >= b.1 + b.3 || b.1 >= a.1 + a.3 {
            return i32::MAX;
        }
        if a.0 + a.2 <= b.0 {
            b.0 - (a.0 + a.2)
        } else if b.0 + b.2 <= a.0 {
            a.0 - (b.0 + b.2)
        } else {
            0
        }
    };
    let word_boxes: Vec<(i32, i32, i32, i32)> =
        owned_words.iter().map(|w| (w.x, w.y, w.w, w.h)).collect();
    let mut flow = vec![false; clusters.len()];
    let mut queue: Vec<usize> = Vec::new();
    for (i, c) in clusters.iter().enumerate() {
        let cb = (c.x, c.y, c.w, c.h);
        if word_boxes
            .iter()
            .any(|&wb| (x_gap(cb, wb) as i64) * 5 < (lh as i64) * 3)
        {
            flow[i] = true;
            queue.push(i);
        }
    }
    while let Some(i) = queue.pop() {
        let ib = (clusters[i].x, clusters[i].y, clusters[i].w, clusters[i].h);
        for (j, c) in clusters.iter().enumerate() {
            if flow[j] {
                continue;
            }
            let cb = (c.x, c.y, c.w, c.h);
            if (x_gap(cb, ib) as i64) * 5 < (lh as i64) * 3 {
                flow[j] = true;
                queue.push(j);
            }
        }
    }

    let rect_of = |c: &InkCluster| Block {
        x: c.x,
        y: c.y,
        w: c.w,
        h: c.h,
        text: String::new(),
        line_height: block.line_height,
    };
    let (mut strips, mut obstacles) = (Vec::new(), Vec::new());
    for (i, c) in clusters.iter().enumerate() {
        let inside = c.x >= block.x && c.x + c.w <= block.x + block.w;
        let outside = c.x + c.w <= block.x || c.x >= block.x + block.w;
        if !inside && !outside {
            continue;
        }
        // The pixel-identity tests qualify even a flow-connected
        // cluster: a lost word is never multicolor and never a
        // flat slab (a badge dot under its own digit word is the
        // flat shape, and shielding it is correct).
        let multicolor = c.sat_ink_full >= 30 && c.hue_arc_full >= 6;
        // Same shape test as the color vote's flat-fill
        // exclusion: a slab is mostly interior, while a blob of
        // merged glyph strokes is mostly boundary — without the
        // boundary condition a lost bold word could pass as a
        // button fill and be shielded from its own translation.
        let flat_fill = c.top_share >= 0.80 && c.ink > (lh * lh) as usize && c.boundary * 5 < c.ink;
        // The substance floor keeps stray specks (a few isolated
        // noise pixels carry no icon) out of the compact test.
        let unconnected_compact = !flow[i] && c.ink >= 12 && c.w * 2 <= lh * 5 && c.h <= lh * 2;
        let loose_size = c.w <= lh * 4 && c.h <= lh * 4;
        let qualifies =
            (multicolor && loose_size) || (flat_fill && loose_size) || unconnected_compact;
        if !qualifies {
            continue;
        }
        if inside {
            strips.push(rect_of(c));
        } else {
            obstacles.push(rect_of(c));
        }
    }
    (strips, obstacles)
}

/// Split single-line blocks at the icon gaps inside them.
///
/// A preserved strip solves the painting problem (the icon's own
/// pixels come back), but not the layout problem: the block's
/// translation is one string typeset across the whole span, and
/// where the source had a word gap wide enough for an icon, the
/// translation — a different language with different word lengths —
/// puts a glyph right where the icon sits, and the restored strip
/// punches a hole in it. Measured on a real IDE footer: "main" and
/// "Full access" grouped into one block, the slashed bell between
/// them preserved as a strip, and the rendered 「フルアクセス」 lost
/// its ア to the bell.
///
/// When a block is a single line and one of its strips sits in a
/// clean word gap — no word rectangle straddles the strip, and
/// words remain on both sides — the icon is really a separator
/// between two items, so the block splits there: each side keeps
/// its own span, is translated on its own, and the icon between
/// them is never inside a cover at all (the per-block cluster scan
/// then reports it as an obstacle bounding both sides instead).
/// Strips that are not in a clean gap — overlapping a word, at the
/// span's edge, in a multi-line block — keep the preserve-strip
/// behaviour exactly as before.
///
/// Membership comes from the one OCR line whose rectangle equals
/// the block's: a single-line block is that line, word for word.
/// Anything else (no such line, several, no words) is left
/// untouched rather than guessed at. Lost words never become
/// strips (the flow test in `non_word_ink_clusters`), so a split
/// point is always an icon gap, never the middle of a word the
/// OCR merely failed to rectangle.
pub fn split_blocks_at_icon_gaps(
    pixels: &[u8],
    img_w: i32,
    img_h: i32,
    lines: &[OcrLine],
    blocks: Vec<Block>,
) -> Vec<Block> {
    if img_w <= 0 || img_h <= 0 || pixels.len() != (img_w as usize) * (img_h as usize) * 4 {
        return blocks;
    }
    let all_words: Vec<crate::ocr::OcrWord> =
        lines.iter().flat_map(|l| l.words.iter().cloned()).collect();
    let mut out: Vec<Block> = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        match split_block_at_icon_gaps(pixels, img_w, img_h, lines, &blocks, index, &all_words) {
            Some(parts) => out.extend(parts),
            None => out.push(block.clone()),
        }
    }
    out
}

fn split_block_at_icon_gaps(
    pixels: &[u8],
    img_w: i32,
    img_h: i32,
    lines: &[OcrLine],
    blocks: &[Block],
    index: usize,
    all_words: &[crate::ocr::OcrWord],
) -> Option<Vec<Block>> {
    let block = &blocks[index];
    // Single-line blocks only: the block is exactly one OCR line
    // (same rectangle) and one row tall. A taller block's strips
    // belong to one of its lines, and a horizontal cut would slice
    // the other lines' text.
    if block.h * 2 > block.line_height * 3 {
        return None;
    }
    let mut members = lines.iter().filter(|l| {
        l.x == block.x && l.y == block.y && l.w == block.w && l.h == block.h && !l.words.is_empty()
    });
    let line = members.next()?;
    if members.next().is_some() {
        return None;
    }
    let mut words: Vec<&crate::ocr::OcrWord> = line.words.iter().collect();
    words.sort_by_key(|w| w.x);

    let prev_bottom = index.checked_sub(1).map(|p| blocks[p].y + blocks[p].h);
    let next_top = blocks.get(index + 1).map(|n| n.y);
    let cover = cover_rect(block, prev_bottom, next_top, img_w, img_h);
    let pre = analyze_cover(pixels, img_w, img_h, block, &cover);
    let (strips, _) = non_word_ink_clusters(
        pixels,
        img_w,
        img_h,
        block,
        &pre.bg,
        &cover,
        bg_average(&pre.bg),
        all_words,
        blocks,
    );
    if strips.is_empty() {
        return None;
    }
    // Merge strips that overlap in x into gap zones (a drawn icon
    // can surface as two nested clusters).
    let mut zones: Vec<(i32, i32)> = strips.iter().map(|s| (s.x, s.x + s.w)).collect();
    zones.sort_unstable();
    let mut merged: Vec<(i32, i32)> = Vec::new();
    for z in zones {
        match merged.last_mut() {
            Some(last) if z.0 < last.1 => last.1 = last.1.max(z.1),
            _ => merged.push(z),
        }
    }
    // A zone is a clean split point when no word straddles it.
    let clean: Vec<(i32, i32)> = merged
        .iter()
        .filter(|&&(zx0, zx1)| !words.iter().any(|w| w.x < zx1 && zx0 < w.x + w.w))
        .copied()
        .collect();
    if clean.is_empty() {
        return None;
    }
    // Partition the words at the clean zones; every word falls on
    // one side or the other because none straddles a zone.
    let mut segments: Vec<Vec<&crate::ocr::OcrWord>> = vec![Vec::new()];
    for w in &words {
        while let Some(&(zx0, _)) = clean.get(segments.len() - 1) {
            if w.x >= zx0 {
                segments.push(Vec::new());
            } else {
                break;
            }
        }
        segments.last_mut().unwrap().push(w);
    }
    let parts: Vec<Block> = segments
        .iter()
        .filter(|seg| !seg.is_empty())
        .map(|seg| {
            let left = seg.iter().map(|w| w.x).min().unwrap_or(block.x);
            let top = seg.iter().map(|w| w.y).min().unwrap_or(block.y);
            let right = seg.iter().map(|w| w.x + w.w).max().unwrap_or(block.x);
            let bottom = seg.iter().map(|w| w.y + w.h).max().unwrap_or(block.y);
            Block {
                x: left,
                y: top,
                w: right - left,
                h: bottom - top,
                text: seg
                    .iter()
                    .map(|w| w.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
                line_height: block.line_height,
            }
        })
        .collect();
    if parts.len() < 2 {
        return None;
    }
    Some(parts)
}

impl Block {
    /// Intersect the rectangle with the image bounds (the size never
    /// grows; a block hanging off an edge keeps its inside part).
    fn clamped_to_image(self, img_w: i32, img_h: i32) -> Block {
        let x = self.x.clamp(0, img_w.max(0));
        let y = self.y.clamp(0, img_h.max(0));
        let right = (self.x + self.w).clamp(x, img_w.max(x));
        let bottom = (self.y + self.h).clamp(y, img_h.max(y));
        Block {
            x,
            y,
            w: right - x,
            h: bottom - y,
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str, x: i32, y: i32, w: i32, h: i32) -> OcrLine {
        OcrLine {
            text: text.to_string(),
            x,
            y,
            w,
            h,
            words: Vec::new(),
        }
    }

    fn word(text: &str, x: i32, y: i32, w: i32, h: i32) -> crate::ocr::OcrWord {
        crate::ocr::OcrWord {
            text: text.to_string(),
            x,
            y,
            w,
            h,
        }
    }

    fn block(x: i32, y: i32, w: i32, h: i32) -> Block {
        block_lh(x, y, w, h, h)
    }

    /// Build a BGRA buffer from a per-pixel RGB function.
    fn image(w: i32, h: i32, f: impl Fn(i32, i32) -> [u8; 3]) -> Vec<u8> {
        let mut out = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let [r, g, b] = f(x, y);
                let idx = ((y * w + x) * 4) as usize;
                out[idx] = b;
                out[idx + 1] = g;
                out[idx + 2] = r;
                out[idx + 3] = 255;
            }
        }
        out
    }

    // ---------- grouping ----------

    #[test]
    fn two_paragraphs_split_on_a_large_gap() {
        let lines = vec![
            line("line one", 0, 0, 200, 20),
            line("line two", 0, 24, 200, 20),
            line("next para", 0, 70, 200, 20),
        ];
        let blocks = group_lines(&lines);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].text, "line one line two");
        assert_eq!((blocks[0].y, blocks[0].h), (0, 44));
        assert_eq!(blocks[1].text, "next para");
    }

    #[test]
    fn gap_of_exactly_one_line_height_does_not_split() {
        let lines = vec![line("a", 0, 0, 100, 20), line("b", 0, 40, 100, 20)];
        assert_eq!(group_lines(&lines).len(), 1);
        let lines = vec![line("a", 0, 0, 100, 20), line("b", 0, 41, 100, 20)];
        assert_eq!(group_lines(&lines).len(), 2);
    }

    #[test]
    fn height_change_splits_only_beyond_forty_percent() {
        // 20 -> 30: diff 10, 10*5=50 > 40 -> split (heading vs body)
        let lines = vec![line("head", 0, 0, 100, 20), line("body", 0, 24, 100, 30)];
        assert_eq!(group_lines(&lines).len(), 2);
        // 20 -> 28: diff 8, 8*5=40, not > 40 -> one block
        let lines = vec![line("a", 0, 0, 100, 20), line("b", 0, 24, 100, 28)];
        assert_eq!(group_lines(&lines).len(), 1);
    }

    #[test]
    fn indent_jump_splits_only_beyond_one_line_height() {
        let lines = vec![line("a", 0, 0, 100, 20), line("b", 21, 24, 100, 20)];
        assert_eq!(group_lines(&lines).len(), 2);
        let lines = vec![line("a", 0, 0, 100, 20), line("b", 20, 24, 100, 20)];
        assert_eq!(group_lines(&lines).len(), 1);
    }

    #[test]
    fn unsorted_lines_are_sorted_and_junk_is_dropped() {
        let lines = vec![
            line("second", 0, 24, 100, 20),
            line("   ", 0, 100, 100, 20),
            line("first", 0, 0, 100, 20),
            line("zero width", 0, 200, 0, 20),
        ];
        let blocks = group_lines(&lines);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].text, "first second");
    }

    #[test]
    fn median_line_height_is_the_middle_value() {
        let lines = vec![
            line("a", 0, 0, 100, 18),
            line("b", 0, 20, 100, 22),
            line("c", 0, 44, 100, 20),
        ];
        let blocks = group_lines(&lines);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].line_height, 20);
    }

    #[test]
    fn median_line_height_averages_the_two_middle_values_for_even_counts() {
        // Heights 20 and 28 stay in one block (diff 8*5 = 40, not > 40);
        // the median of [20, 28] is 24, not the lower value 20.
        let lines = vec![line("a", 0, 0, 100, 20), line("b", 0, 24, 100, 28)];
        let blocks = group_lines(&lines);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].line_height, 24);
    }

    #[test]
    fn empty_input_groups_to_nothing() {
        assert!(group_lines(&[]).is_empty());
    }

    // ---------- centered runs (menus) ----------

    #[test]
    fn centered_menu_lines_split_into_one_block_per_item() {
        // The measured geometry of a real game menu (diagnosis probe,
        // 2026-12-17): nine centered items, centers within 4px, pitch
        // ~86px, widths varying 5x. The pairwise rules merged them
        // into 3 blocks; the centered-run rule must give 9.
        let lines = vec![
            line("S uadO erations", 117, 55, 524, 56),
            line("Disband Squad", 162, 141, 433, 73),
            line("Form New Squad", 134, 227, 493, 72),
            line("Reorder Squads", 155, 313, 451, 71),
            line("Unit Status", 219, 406, 322, 47),
            line("Use Item", 255, 491, 248, 48),
            line("Change Class", 194, 570, 372, 72),
            line("Dismiss Unit", 198, 662, 365, 48),
            line("Exit", 330, 748, 105, 47),
        ];
        let blocks = group_lines(&lines);
        assert_eq!(blocks.len(), 9);
        let texts: Vec<&str> = blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "S uadO erations",
                "Disband Squad",
                "Form New Squad",
                "Reorder Squads",
                "Unit Status",
                "Use Item",
                "Change Class",
                "Dismiss Unit",
                "Exit",
            ]
        );
        // Same-color neighbours the color split could not separate
        // are individual blocks now.
        assert_eq!(blocks[4].text, "Unit Status");
        assert_eq!(blocks[5].text, "Use Item");
        assert_eq!(blocks[6].text, "Change Class");
        assert_eq!(blocks[7].text, "Dismiss Unit");
    }

    #[test]
    fn left_aligned_paragraph_with_short_last_line_stays_merged() {
        let lines = vec![
            line("The quick brown fox jumps", 0, 0, 400, 20),
            line("over the lazy dog and runs", 0, 24, 400, 20),
            line("through the forest all day", 0, 48, 400, 20),
            line("long.", 0, 72, 150, 20),
        ];
        let blocks = group_lines(&lines);
        assert_eq!(blocks.len(), 1);
        assert_eq!(
            blocks[0].text,
            "The quick brown fox jumps over the lazy dog and runs through the forest all day long."
        );
    }

    #[test]
    fn ragged_right_paragraph_stays_merged() {
        // Left edges coincide (no wander) even though widths and
        // centers drift: not a centered run.
        let lines = vec![
            line("alpha bravo charlie", 0, 0, 400, 20),
            line("delta echo foxtrot", 0, 24, 380, 20),
            line("golf hotel india", 0, 48, 395, 20),
            line("juliett kilo", 0, 72, 200, 20),
        ];
        assert_eq!(group_lines(&lines).len(), 1);
    }

    #[test]
    fn two_centered_lines_do_not_form_a_run() {
        // A title and its subtitle: below the minimum run length, so
        // the ordinary geometric rules decide — and they merge here.
        let lines = vec![
            line("Title", 100, 0, 200, 30),
            line("Subtitle", 125, 38, 150, 24),
        ];
        let blocks = group_lines(&lines);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].text, "Title Subtitle");
    }

    #[test]
    fn centered_run_of_three_splits_per_line() {
        // The judgment call, encoded: a centered three-line poem is
        // split per line like a menu. Each line keeps its own
        // position; the pairwise rules alone would merge these
        // (every consecutive left shift is within one line height,
        // the wander accumulates gradually).
        let lines = vec![
            line("short verse", 250, 0, 100, 25),
            line("a longer verse line", 230, 35, 140, 25),
            line("the longest verse of all", 210, 70, 180, 25),
        ];
        let blocks = group_lines(&lines);
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0].text, "short verse");
        assert_eq!(blocks[1].text, "a longer verse line");
        assert_eq!(blocks[2].text, "the longest verse of all");
    }

    #[test]
    fn centered_lines_with_similar_widths_stay_merged() {
        // Centers coincide but the left edges barely wander (widths
        // are near-equal): not a run, and the geometric rules merge.
        let lines = vec![
            line("first centered line", 100, 0, 200, 20),
            line("second centered one", 110, 30, 180, 20),
            line("third centered line", 105, 60, 190, 20),
        ];
        assert_eq!(group_lines(&lines).len(), 1);
    }

    #[test]
    fn centered_lines_with_irregular_pitch_stay_merged() {
        // The pitch rhythm breaks (30 then 62), so no run forms even
        // though the centers coincide and the edges wander.
        let lines = vec![
            line("one", 250, 0, 100, 35),
            line("two two", 235, 30, 130, 35),
            line("three three three", 215, 92, 170, 35),
        ];
        assert_eq!(group_lines(&lines).len(), 1);
    }

    #[test]
    fn first_line_indented_paragraph_stays_merged() {
        // One indented first line: the center moves by half the
        // indent and the right edge stays put — not a centered run.
        let lines = vec![
            line("indented first line", 20, 0, 380, 20),
            line("body of the paragraph", 0, 28, 400, 20),
            line("more body text here", 0, 56, 400, 20),
        ];
        assert_eq!(group_lines(&lines).len(), 1);
    }

    #[test]
    fn hanging_indent_lines_stay_merged() {
        let lines = vec![
            line("bullet heading", 0, 0, 400, 20),
            line("wrapped continuation", 20, 28, 380, 20),
            line("another continuation", 20, 56, 375, 20),
        ];
        assert_eq!(group_lines(&lines).len(), 1);
    }

    #[test]
    fn right_aligned_lines_stay_merged() {
        // Right edges coincide: no right wander, whatever the
        // centers do.
        let lines = vec![
            line("short", 200, 0, 200, 20),
            line("a longer line", 180, 28, 220, 20),
            line("a longer line", 180, 56, 220, 20),
        ];
        assert_eq!(group_lines(&lines).len(), 1);
    }

    #[test]
    fn same_center_paragraph_above_menu_stays_whole() {
        // A full-width paragraph whose center coincides with the
        // menu below it: the paragraph's equal boxes stop the run
        // growth, and the run may not start on its last line either.
        let lines = vec![
            line("para one", 100, 0, 400, 20),
            line("para two", 100, 26, 400, 20),
            line("para three", 100, 52, 400, 20),
            line("Play", 250, 90, 100, 20),
            line("Settings", 200, 128, 200, 20),
            line("Quit", 260, 166, 80, 20),
        ];
        let blocks = group_lines(&lines);
        assert_eq!(blocks.len(), 4);
        assert_eq!(blocks[0].text, "para one para two para three");
        assert_eq!(blocks[1].text, "Play");
        assert_eq!(blocks[2].text, "Settings");
        assert_eq!(blocks[3].text, "Quit");
    }

    #[test]
    fn drifting_pitch_tail_is_trimmed_not_the_whole_run() {
        // Pitches 50, 50, then a spacing element drifting away
        // (74, 110, 164 — each within [2/3, 3/2] of the previous,
        // but not of the median). The valid menu in front is kept;
        // only the drifting tail is trimmed off the run.
        let lines = vec![
            line("New Game", 200, 0, 200, 30),
            line("Continue", 180, 50, 240, 30),
            line("Options", 230, 100, 140, 30),
            line("drift one", 200, 174, 200, 30),
            line("drift two", 190, 284, 220, 30),
            line("drift three", 210, 448, 180, 30),
        ];
        let blocks = group_lines(&lines);
        assert_eq!(blocks[0].text, "New Game");
        assert_eq!(blocks[1].text, "Continue");
        assert_eq!(blocks[2].text, "Options");
        assert_eq!(blocks.len(), 6);
    }

    #[test]
    fn menu_run_survives_a_close_center_line_before_it() {
        // A preceding element whose center is 9px off the menu's:
        // too far for the tightened center spread, so the run starts
        // at the menu itself and all four items are caught.
        let lines = vec![
            line("some header element", 109, 0, 400, 20),
            line("Play", 250, 28, 100, 20),
            line("Settings", 200, 56, 200, 20),
            line("Credits", 247, 84, 101, 20),
            line("Quit Game", 240, 112, 120, 20),
        ];
        let blocks = group_lines(&lines);
        assert_eq!(blocks.len(), 5);
        assert_eq!(blocks[1].text, "Play");
        assert_eq!(blocks[4].text, "Quit Game");
    }

    #[test]
    fn same_center_paragraph_below_menu_stays_whole() {
        // The mirror of the above-menu case: growth overshoots into
        // the paragraph's first lines, and the tail trims hand them
        // back.
        let lines = vec![
            line("Play", 250, 0, 100, 20),
            line("Settings", 200, 38, 200, 20),
            line("Quit", 260, 76, 80, 20),
            line("para one", 100, 114, 400, 20),
            line("para two", 100, 140, 400, 20),
            line("para three", 100, 166, 400, 20),
        ];
        let blocks = group_lines(&lines);
        assert_eq!(blocks.len(), 4);
        assert_eq!(blocks[0].text, "Play");
        assert_eq!(blocks[1].text, "Settings");
        assert_eq!(blocks[2].text, "Quit");
        assert_eq!(blocks[3].text, "para one para two para three");
    }

    #[test]
    fn menu_with_identical_first_pair_still_splits() {
        // Two adjacent items with the same box (a "New Game" /
        // "Continue" pair drawn at the same width): the head trim
        // sacrifices only the outer line, the rest of the run is
        // still marked, and the trimmed line is fenced into its own
        // block.
        let lines = vec![
            line("New Game", 210, 0, 180, 30),
            line("Continue", 210, 45, 180, 30),
            line("Options", 225, 90, 150, 30),
            line("Quit", 250, 135, 100, 30),
        ];
        let blocks = group_lines(&lines);
        assert_eq!(blocks.len(), 4);
        assert_eq!(blocks[0].text, "New Game");
        assert_eq!(blocks[1].text, "Continue");
        assert_eq!(blocks[2].text, "Options");
        assert_eq!(blocks[3].text, "Quit");
    }

    #[test]
    fn head_pitch_drift_trims_the_head_not_the_menu() {
        // Pitches 72, 50, then the menu's steady 34s: the median
        // check drops the deviating HEAD pitch (not the tail), so
        // the whole menu survives.
        let lines = vec![
            line("h0", 200, 0, 200, 25),
            line("h1", 180, 72, 240, 25),
            line("m0", 230, 122, 140, 25),
            line("m1", 200, 156, 200, 25),
            line("m2", 210, 190, 180, 25),
            line("m3", 220, 224, 160, 25),
            line("m4", 230, 258, 140, 25),
        ];
        let blocks = group_lines(&lines);
        assert_eq!(blocks.len(), 7);
        assert_eq!(blocks[0].text, "h0");
        assert_eq!(blocks[1].text, "h1");
        assert_eq!(blocks[6].text, "m4");
    }

    #[test]
    fn header_within_center_tolerance_is_trimmed_as_outlier() {
        // A header whose center is 4.5px off the menu's (within the
        // growth tolerance) dominates the center spread; dropping it
        // halves the spread to zero, so it is trimmed and the scan
        // then finds the whole menu.
        let lines = vec![
            line("header", 104, 0, 401, 20),
            line("Play", 250, 28, 100, 20),
            line("Settings", 200, 56, 200, 20),
            line("Credits", 249, 84, 100, 20),
            line("Quit Game", 240, 112, 120, 20),
        ];
        let blocks = group_lines(&lines);
        assert_eq!(blocks.len(), 5);
        assert_eq!(blocks[0].text, "header");
        assert_eq!(blocks[1].text, "Play");
        assert_eq!(blocks[4].text, "Quit Game");
    }

    #[test]
    fn centered_run_is_fenced_off_from_surrounding_paragraph() {
        let lines = vec![
            line("paragraph line before", 0, 0, 400, 20),
            line("short verse", 250, 30, 100, 20),
            line("a longer verse line", 230, 65, 140, 20),
            line("the longest verse of all", 210, 100, 180, 20),
            line("paragraph line after", 0, 130, 400, 20),
        ];
        let blocks = group_lines(&lines);
        assert_eq!(blocks.len(), 5);
        assert_eq!(blocks[0].text, "paragraph line before");
        assert_eq!(blocks[1].text, "short verse");
        assert_eq!(blocks[3].text, "the longest verse of all");
        assert_eq!(blocks[4].text, "paragraph line after");
    }

    // ---------- background & text color ----------

    #[test]
    fn flat_white_with_black_glyphs() {
        // 40x40 white; block 10,10 20x10; a few black "glyph" pixels inside.
        let img = image(40, 40, |x, y| {
            if (10..30).contains(&x) && (10..20).contains(&y) && (x + y) % 3 == 0 {
                [0, 0, 0]
            } else {
                [255, 255, 255]
            }
        });
        let a = analyze_block(&img, 40, 40, &block(10, 10, 20, 10));
        assert_eq!(a.bg, BgFill::Flat([255, 255, 255]));
        assert_eq!(a.text_color, [0, 0, 0]);
    }

    #[test]
    fn colored_text_color_is_adopted_when_readable() {
        let img = image(40, 40, |x, y| {
            if (10..30).contains(&x) && (10..20).contains(&y) && (x + y) % 3 == 0 {
                [200, 0, 0]
            } else {
                [255, 255, 255]
            }
        });
        let a = analyze_block(&img, 40, 40, &block(10, 10, 20, 10));
        assert_eq!(a.bg, BgFill::Flat([255, 255, 255]));
        assert_eq!(a.text_color, [200, 0, 0]);
    }

    #[test]
    fn low_contrast_candidate_falls_back_to_black() {
        let img = image(40, 40, |x, y| {
            if (10..30).contains(&x) && (10..20).contains(&y) && (x + y) % 3 == 0 {
                [200, 200, 200]
            } else {
                [255, 255, 255]
            }
        });
        let a = analyze_block(&img, 40, 40, &block(10, 10, 20, 10));
        assert_eq!(a.text_color, [0, 0, 0]);
    }

    #[test]
    fn dark_background_with_white_glyphs() {
        let img = image(40, 40, |x, y| {
            if (10..30).contains(&x) && (10..20).contains(&y) && (x + y) % 3 == 0 {
                [255, 255, 255]
            } else {
                [0, 0, 0]
            }
        });
        let a = analyze_block(&img, 40, 40, &block(10, 10, 20, 10));
        assert_eq!(a.bg, BgFill::Flat([0, 0, 0]));
        assert_eq!(a.text_color, [255, 255, 255]);
    }

    #[test]
    fn blue_on_dark_background_is_adopted() {
        // The Steam-link blue of the bug report: contrast ~5.1 against
        // the near-black page, well above MIN_CONTRAST, so the sampled
        // color must survive as-is.
        let img = image(40, 40, |x, y| {
            if (10..30).contains(&x) && (10..20).contains(&y) && (x + y) % 3 == 0 {
                [77, 150, 238]
            } else {
                [36, 36, 41]
            }
        });
        let a = analyze_block(&img, 40, 40, &block(10, 10, 20, 10));
        assert_eq!(a.bg, BgFill::Flat([36, 36, 41]));
        assert_eq!(a.text_color, [77, 150, 238]);
    }

    #[test]
    fn light_gray_footnote_ink_is_adopted() {
        // A #a3a3a3 footnote on white: contrast ~2.5, the source's
        // own deliberate gray. Above the 1.8 floor the sampled ink
        // is adopted as-is instead of being forced to black.
        let img = image(40, 40, |x, y| {
            if (10..30).contains(&x) && (10..20).contains(&y) && (x + y) % 3 == 0 {
                [163, 163, 163]
            } else {
                [255, 255, 255]
            }
        });
        let a = analyze_block(&img, 40, 40, &block(10, 10, 20, 10));
        assert_eq!(a.text_color, [163, 163, 163]);
    }

    #[test]
    fn draft_gray_ink_just_above_the_floor_is_adopted() {
        // #bcbcbc draft text on white: contrast ~1.9, inside the
        // band the 1.8 floor was chosen for. This pins the floor:
        // raising MIN_CONTRAST back to 2.0 must fail this test.
        let img = image(40, 40, |x, y| {
            if (10..30).contains(&x) && (10..20).contains(&y) && (x + y) % 3 == 0 {
                [188, 188, 188]
            } else {
                [255, 255, 255]
            }
        });
        let a = analyze_block(&img, 40, 40, &block(10, 10, 20, 10));
        assert_eq!(a.text_color, [188, 188, 188]);
    }

    #[test]
    fn low_contrast_on_dark_falls_back_to_white() {
        // A gray barely lighter than the page (contrast ~1.7) is real
        // ink but unreadable as a translation color: the fallback
        // still applies on dark backgrounds.
        let img = image(40, 40, |x, y| {
            if (10..30).contains(&x) && (10..20).contains(&y) && (x + y) % 3 == 0 {
                [70, 72, 80]
            } else {
                [36, 36, 41]
            }
        });
        let a = analyze_block(&img, 40, 40, &block(10, 10, 20, 10));
        assert_eq!(a.text_color, [255, 255, 255]);
    }

    /// 240x130 dark page: a blue line over two white lines, glyph
    /// pixels on the (x + y) % 3 pattern inside each line rect.
    fn two_color_image() -> Vec<u8> {
        image(240, 130, |x, y| {
            let in_x = (20..220).contains(&x);
            let glyph = (x + y) % 3 == 0;
            if in_x && (10..34).contains(&y) && glyph {
                [77, 150, 238]
            } else if in_x && ((44..68).contains(&y) || (78..102).contains(&y)) && glyph {
                [239, 239, 241]
            } else {
                [36, 36, 41]
            }
        })
    }

    #[test]
    fn split_separates_blue_heading_from_white_body() {
        let img = two_color_image();
        let lines = vec![
            line("heading", 20, 10, 200, 24),
            line("body one", 20, 44, 200, 24),
            line("body two", 20, 78, 200, 24),
        ];
        let blocks = split_blocks_by_line_color(&img, 240, 130, &lines, group_lines(&lines));
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].text, "heading");
        assert_eq!(blocks[1].text, "body one body two");
        // Each run now votes its own color: the heading keeps its
        // blue instead of drowning in the body's white majority.
        assert_eq!(
            analyze_block(&img, 240, 130, &blocks[0]).text_color,
            [77, 150, 238]
        );
        assert_eq!(
            analyze_block(&img, 240, 130, &blocks[1]).text_color,
            [239, 239, 241]
        );
    }

    #[test]
    fn split_keeps_uniform_block_whole() {
        let img = image(240, 130, |x, y| {
            if (20..220).contains(&x)
                && ((10..34).contains(&y) || (44..68).contains(&y))
                && (x + y) % 3 == 0
            {
                [239, 239, 241]
            } else {
                [36, 36, 41]
            }
        });
        let lines = vec![line("one", 20, 10, 200, 24), line("two", 20, 44, 200, 24)];
        let grouped = group_lines(&lines);
        let blocks = split_blocks_by_line_color(&img, 240, 130, &lines, grouped.clone());
        assert_eq!(blocks, grouped);
    }

    #[test]
    fn dominant_color_prefers_strong_ink_over_background_texture() {
        // Hairline stripes (barely past the ink threshold) cover far
        // more pixels than the sparse dark glyphs. A plain count would
        // call the line gray; the distance-weighted vote must still
        // find the glyph color.
        let img = image(200, 60, |x, y| {
            if (20..50).contains(&x) && (20..30).contains(&y) {
                [10, 10, 10]
            } else if y % 8 == 0 {
                [215, 215, 215]
            } else {
                [255, 255, 255]
            }
        });
        let line = line("glyphs", 0, 0, 200, 60);
        let block = block(0, 0, 200, 60);
        let bg = BgFill::Flat([255, 255, 255]);
        let got = dominant_ink_color(&img, 200, 60, &line, &bg, &block, [255, 255, 255]);
        assert_eq!(got, Some([10, 10, 10]));
    }

    #[test]
    fn split_ignores_mere_shade_differences() {
        // A dimmer second line (secondary text gray) is a shade, not
        // a color change: dist^2 ~3400 stays under the split
        // threshold, so the paragraph is not fragmented.
        let img = image(240, 130, |x, y| {
            let in_x = (20..220).contains(&x);
            let glyph = (x + y) % 3 == 0;
            if in_x && (10..34).contains(&y) && glyph {
                [239, 239, 241]
            } else if in_x && (44..68).contains(&y) && glyph {
                [205, 205, 208]
            } else {
                [36, 36, 41]
            }
        });
        let lines = vec![line("main", 20, 10, 200, 24), line("sub", 20, 44, 200, 24)];
        let grouped = group_lines(&lines);
        let blocks = split_blocks_by_line_color(&img, 240, 130, &lines, grouped.clone());
        assert_eq!(blocks, grouped);
    }

    #[test]
    fn split_passes_foreign_blocks_through_unchanged() {
        // Blocks that are not exactly group_lines' output for the
        // given lines (here: one block's text rewritten) have no
        // trustworthy membership, so split returns them untouched
        // instead of guessing from geometry.
        let img = two_color_image();
        let lines = vec![
            line("heading", 20, 10, 200, 24),
            line("body one", 20, 44, 200, 24),
            line("body two", 20, 78, 200, 24),
        ];
        let mut foreign = group_lines(&lines);
        foreign[0].text = "rewritten elsewhere".to_string();
        let out = split_blocks_by_line_color(&img, 240, 130, &lines, foreign.clone());
        assert_eq!(out, foreign);
    }

    #[test]
    fn split_never_duplicates_a_line_contained_in_a_neighbour_block() {
        // A chat action row level with a paragraph's last line: the
        // "Reply" line groups INTO the paragraph (same x, small
        // gap), while "Share" — pushed right past the split
        // threshold — forms its own block, even though its rect
        // sits fully inside the paragraph block's wide box.
        // Containment-based membership claimed "Share" for the
        // paragraph, and its own block then passed through whole:
        // the line rendered twice.
        let img = image(240, 130, |x, y| {
            let glyph = (x + y) % 3 == 0;
            let body = (20..220).contains(&x) && ((10..34).contains(&y) || (44..68).contains(&y));
            let reply = (20..80).contains(&x) && (78..102).contains(&y);
            let share = (150..210).contains(&x) && (78..102).contains(&y);
            if glyph && body {
                [30, 30, 30]
            } else if glyph && (reply || share) {
                [120, 120, 128]
            } else {
                [250, 250, 250]
            }
        });
        let lines = vec![
            line("body one", 20, 10, 200, 24),
            line("body two", 20, 44, 200, 24),
            line("Reply", 20, 78, 60, 24),
            line("Share", 150, 78, 60, 24),
        ];
        let blocks = group_lines(&lines);
        assert_eq!(blocks.len(), 2);
        let out = split_blocks_by_line_color(&img, 240, 130, &lines, blocks);
        let texts: Vec<&str> = out.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, ["body one body two", "Reply", "Share"]);
    }

    #[test]
    fn gradient_background_is_reconstructed_by_interpolation() {
        // Rows grade linearly black (top) -> white (bottom) over 40 rows.
        let img = image(40, 40, |_x, y| {
            let v = (y * 255 / 39) as u8;
            [v, v, v]
        });
        let a = analyze_block(&img, 40, 40, &block(10, 15, 20, 10));
        let BgFill::Gradient(fill) = a.bg else {
            panic!("expected gradient fill, got {:?}", a.bg);
        };
        assert_eq!(fill.len(), 20 * 10 * 4);
        // Center pixel (10, 5) of the block: true gradient value around
        // row 20 is ~130; the interpolation must land close to it.
        let idx = ((5 * 20 + 10) * 4) as usize;
        let (b, g, r) = (fill[idx], fill[idx + 1], fill[idx + 2]);
        for v in [r, g, b] {
            assert!((122..=140).contains(&v), "center channel {v} not near 131");
        }
    }

    #[test]
    fn gradient_sampling_ignores_glyph_fringes_on_the_edge_lines() {
        // Same vertical gradient as above, but the first two rows below
        // the block carry bright "descender tip" pixels at a few
        // columns. A single-line bottom sample would smear them
        // through the fill; the median over the lines outside the edge
        // must not.
        let img = image(40, 40, |x, y| {
            if (25..27).contains(&y) && (12..16).contains(&x) {
                [255, 255, 0]
            } else {
                let v = (y * 255 / 39) as u8;
                [v, v, v]
            }
        });
        let a = analyze_block(&img, 40, 40, &block(10, 15, 20, 10));
        let BgFill::Gradient(fill) = a.bg else {
            panic!("expected gradient fill, got {:?}", a.bg);
        };
        // No fill pixel may take on the fringe's yellow. The
        // per-channel median can leave a faint tint where the fringe
        // straddled the median, but the strong yellow (red minus blue
        // of 255 in the fringe) must be gone: every pixel stays close
        // to a gray of the underlying gradient.
        for chunk in fill.chunks_exact(4) {
            let (b, g, r) = (chunk[0] as i32, chunk[1] as i32, chunk[2] as i32);
            assert!((r - b).abs() <= 24, "fringe tint leaked: r={r} g={g} b={b}");
            assert!((r - g).abs() <= 24, "fringe tint leaked: r={r} g={g} b={b}");
        }
    }

    /// Border-ring pixels of a gradient fill, as RGB.
    fn fill_ring(fill: &[u8], w: i32, h: i32) -> Vec<(i32, i32, [u8; 3])> {
        let mut out = Vec::new();
        for py in 0..h {
            for px in 0..w {
                if px == 0 || py == 0 || px == w - 1 || py == h - 1 {
                    let idx = ((py * w + px) * 4) as usize;
                    out.push((px, py, [fill[idx + 2], fill[idx + 1], fill[idx]]));
                }
            }
        }
        out
    }

    #[test]
    fn gradient_fill_border_matches_the_true_background_on_linear_gradients() {
        // Seam regression test: the interpolation weights are measured
        // from the median anchors' effective positions (3 px beyond
        // the near edge, 2 px beyond the far edge), so on a linear
        // gradient the fill's border ring must reproduce the true
        // background at those pixels. With border-anchored weights the
        // ring sat ~1.5 slope-steps inside the truth (5 units at this
        // slope) and every block showed a rectangular outline.
        // Vertical gradient, slope 4/row.
        let img = image(100, 90, |_x, y| {
            let v = (y * 4).min(255) as u8;
            [v, v, v]
        });
        let a = analyze_block(&img, 100, 90, &block(20, 30, 60, 30));
        let BgFill::Gradient(fill) = a.bg else {
            panic!("expected gradient fill, got {:?}", a.bg);
        };
        for (px, py, rgb) in fill_ring(&fill, 60, 30) {
            let truth = ((30 + py) * 4).min(255) as i32;
            for v in rgb {
                assert!(
                    (v as i32 - truth).abs() <= 1,
                    "border pixel ({px},{py}) channel {v} vs true {truth}"
                );
            }
        }
        // Horizontal gradient, slope 3/col, different channels.
        let img = image(100, 90, |x, _y| {
            let v = (x * 3).min(255) as u8;
            [v, 255 - v, 128]
        });
        let a = analyze_block(&img, 100, 90, &block(20, 30, 60, 30));
        let BgFill::Gradient(fill) = a.bg else {
            panic!("expected gradient fill, got {:?}", a.bg);
        };
        for (px, _py, rgb) in fill_ring(&fill, 60, 30) {
            let truth = ((20 + px) * 3).min(255) as i32;
            assert!((rgb[0] as i32 - truth).abs() <= 1);
            assert!((rgb[1] as i32 - (255 - truth)).abs() <= 1);
            assert!((rgb[2] as i32 - 128).abs() <= 1);
        }
    }

    #[test]
    fn gradient_fill_border_survives_two_line_glyph_fringe() {
        // Fringe (descender tips, anti-aliasing) can reach 2 px past
        // the OCR rectangles. The 5-line median must keep it out of
        // the fill's border ring: a 3-line median leaks it as dark
        // smears (measured ring error p95 of 30), so this test pins
        // the wider sampling down.
        let img = image(100, 90, |x, y| {
            if (28..=29).contains(&y) || (60..=61).contains(&y) {
                if x % 7 == 3 {
                    return [0, 0, 0];
                }
            }
            let v = (y * 2).min(255) as u8;
            [v, v, v]
        });
        let a = analyze_block(&img, 100, 90, &block(20, 30, 60, 30));
        let BgFill::Gradient(fill) = a.bg else {
            panic!("expected gradient fill, got {:?}", a.bg);
        };
        for (px, py, rgb) in fill_ring(&fill, 60, 30) {
            let truth = ((30 + py) * 2).min(255) as i32;
            for v in rgb {
                assert!(
                    (v as i32 - truth).abs() <= 2,
                    "border pixel ({px},{py}) channel {v} vs true {truth}"
                );
            }
        }
    }

    #[test]
    fn gradient_fill_is_full_block_size_even_at_the_image_edge() {
        // Non-flat 100x100 image; the block hangs off the right edge.
        // The fill must still be block.w * block.h * 4 bytes (the
        // documented contract the GUI relies on).
        let img = image(100, 100, |_x, y| {
            let v = (y * 255 / 99) as u8;
            [v, v, v]
        });
        let a = analyze_block(&img, 100, 100, &block(90, 10, 20, 10));
        let BgFill::Gradient(fill) = a.bg else {
            panic!("expected gradient fill, got {:?}", a.bg);
        };
        assert_eq!(fill.len(), 20 * 10 * 4);
    }

    #[test]
    fn absurd_block_coordinates_yield_the_safe_default() {
        // Must not panic (i32 overflow) in a debug build.
        let img = vec![0u8, 0, 0, 255];
        let a = analyze_block(&img, 1, 1, &block(i32::MAX, 0, 1, 1));
        assert_eq!(a.bg, BgFill::Flat([255, 255, 255]));
        assert_eq!(a.text_color, [0, 0, 0]);
        let a = analyze_block(&img, 1, 1, &block(0, i32::MAX, 1, 1));
        assert_eq!(a.bg, BgFill::Flat([255, 255, 255]));
    }

    #[test]
    fn minority_band_contamination_stays_flat() {
        // Flat white with 20 dark pixels sprinkled into the sampling band
        // (row y=8 sits in the band above the block at y=10).
        let img = image(40, 40, |x, y| {
            if y == 8 && (10..30).contains(&x) {
                [0, 0, 0]
            } else {
                [255, 255, 255]
            }
        });
        let a = analyze_block(&img, 40, 40, &block(10, 10, 20, 10));
        assert_eq!(a.bg, BgFill::Flat([255, 255, 255]));
    }

    #[test]
    fn malformed_input_yields_the_safe_default() {
        let a = analyze_block(&[0u8; 8], 40, 40, &block(0, 0, 10, 10));
        assert_eq!(a.bg, BgFill::Flat([255, 255, 255]));
        assert_eq!(a.text_color, [0, 0, 0]);
    }

    // ---------- luminance / contrast ----------

    #[test]
    fn luminance_and_contrast_endpoints() {
        assert!((relative_luminance([255, 255, 255]) - 1.0).abs() < 1e-9);
        assert_eq!(relative_luminance([0, 0, 0]), 0.0);
        assert!((contrast_ratio([0, 0, 0], [255, 255, 255]) - 21.0).abs() < 0.01);
        assert!((contrast_ratio([255, 255, 255], [0, 0, 0]) - 21.0).abs() < 0.01);
    }

    // ---------- fit rule ----------

    const MEASURED: [(i32, i32); 11] = [
        (100, 100),
        (95, 95),
        (90, 90),
        (85, 85),
        (80, 80),
        (75, 75),
        (70, 70),
        (65, 65),
        (60, 60),
        (55, 55),
        (50, 50),
    ];

    #[test]
    fn fit_without_a_block_below_uses_full_size() {
        assert_eq!(choose_fit(&MEASURED, 0, 40, None), (100, 100));
    }

    #[test]
    fn fit_shrinks_only_until_the_collision_clears() {
        // Block at top 0; next block top at 88: 100..90 collide, 85 fits.
        assert_eq!(choose_fit(&MEASURED, 0, 40, Some(88)), (85, 85));
    }

    #[test]
    fn fit_does_not_shrink_when_nothing_grows() {
        // The original block (top 100, height 40) already overlaps the
        // next block's top (138) and the text needs no growth: shrinking
        // the font would change nothing about the overlap, so the full
        // size must be kept.
        let measured = [
            (100, 30),
            (95, 28),
            (90, 26),
            (85, 25),
            (80, 23),
            (75, 21),
            (70, 20),
        ];
        assert_eq!(choose_fit(&measured, 100, 40, Some(138)), (100, 40));
    }

    #[test]
    fn fit_accepts_overlap_at_the_floor_rather_than_cutting_text() {
        assert_eq!(choose_fit(&MEASURED, 0, 40, Some(50)), (50, 50));
    }

    #[test]
    fn fit_height_never_goes_below_the_block_height() {
        assert_eq!(choose_fit(&[(100, 30)], 0, 40, None), (100, 40));
        assert_eq!(choose_fit(&[], 0, 40, None), (100, 40));
    }

    // ---------- fit stages: within-height, then sideways ----------

    #[test]
    fn scale_fitting_height_prefers_the_largest_fitting_scale() {
        // Block height 88: 100..90 need more, 85 is the first that fits.
        assert_eq!(scale_fitting_height(&MEASURED, 88), Some(85));
        assert_eq!(scale_fitting_height(&MEASURED, 100), Some(100));
        assert_eq!(scale_fitting_height(&MEASURED, 50), Some(50));
    }

    #[test]
    fn scale_fitting_height_is_none_when_even_the_floor_overflows() {
        assert_eq!(scale_fitting_height(&MEASURED, 49), None);
        assert_eq!(scale_fitting_height(&[], 100), None);
    }

    #[test]
    fn expansion_side_picks_the_roomier_side() {
        assert_eq!(expansion_side(300, 100), Some((true, 300)));
        assert_eq!(expansion_side(100, 300), Some((false, 300)));
        // Ties go right.
        assert_eq!(expansion_side(200, 200), Some((false, 200)));
        // One-sided room still expands.
        assert_eq!(expansion_side(0, 50), Some((false, 50)));
        assert_eq!(expansion_side(50, 0), Some((true, 50)));
    }

    #[test]
    fn expansion_side_is_none_without_room() {
        assert_eq!(expansion_side(0, 0), None);
        assert_eq!(expansion_side(-10, -5), None);
    }

    #[test]
    fn candidate_widths_grow_evenly_up_to_the_cap() {
        assert_eq!(
            candidate_widths(100, 80),
            vec![110, 120, 130, 140, 150, 160, 170, 180]
        );
        // The last candidate is always exactly the cap.
        assert_eq!(candidate_widths(100, 83).last(), Some(&183));
        // Widths are strictly increasing even for tiny rooms.
        let widths = candidate_widths(100, 3);
        assert!(widths.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(widths.last(), Some(&103));
    }

    #[test]
    fn candidate_widths_are_empty_without_room() {
        assert!(candidate_widths(100, 0).is_empty());
        assert!(candidate_widths(100, -20).is_empty());
        assert!(candidate_widths(0, 100).is_empty());
    }

    #[test]
    fn choose_wide_width_picks_the_narrowest_fitting_width() {
        let measured = [(200, 300), (300, 220), (400, 180), (500, 150)];
        assert_eq!(choose_wide_width(&measured, 200), Some(400));
        assert_eq!(choose_wide_width(&measured, 300), Some(200));
        assert_eq!(choose_wide_width(&measured, 149), None);
        assert_eq!(choose_wide_width(&[], 200), None);
    }

    // ---------- font size ----------

    #[test]
    fn font_px_is_the_line_height_with_a_floor() {
        // Physical pixels end to end: no scale division anymore.
        assert_eq!(font_px_for(32), 32);
        assert_eq!(font_px_for(20), 20);
        assert_eq!(font_px_for(8), MIN_FONT_PX);
        assert_eq!(font_px_for(0), MIN_FONT_PX);
    }

    // ---------- cover rect ----------

    /// Build a one-line row block: height equals its line height.
    fn row(y: i32, line_height: i32) -> Block {
        block_lh(0, y, 300, line_height, line_height)
    }

    /// Uniform background colors for the unification tests: one
    /// shared surface for every block.
    fn same_bg(n: usize) -> Vec<[u8; 3]> {
        vec![[24, 24, 28]; n]
    }

    #[test]
    fn list_unification_unifies_a_discord_like_list() {
        // Nine rows with a few px of size jitter and a mix of
        // read-gray and unread-white ink, gray in the majority.
        let sizes = [30, 32, 30, 34, 32, 30, 32, 34, 32];
        let gray = [128, 132, 138];
        let white = [219, 221, 225];
        let mut blocks = Vec::new();
        let mut colors = Vec::new();
        for (i, lh) in sizes.iter().enumerate() {
            blocks.push(row(i as i32 * 44, *lh));
            colors.push(if i % 3 == 2 { white } else { gray });
        }
        let plan =
            plan_list_unification(&blocks, &colors, &same_bg(blocks.len())).expect("list-like");
        // Median of the jittered sizes, and the dominant color.
        assert_eq!(plan.font_px, 32);
        assert_eq!(plan.text_color, gray);
        assert!(plan.members.iter().all(|m| *m));
    }

    #[test]
    fn list_unification_picks_the_dominant_color() {
        let white = [230, 230, 230];
        let gray = [120, 124, 130];
        let mut blocks = Vec::new();
        let mut colors = Vec::new();
        for i in 0..8 {
            blocks.push(row(i * 40, 30));
            colors.push(if i < 3 { white } else { gray });
        }
        let plan =
            plan_list_unification(&blocks, &colors, &same_bg(blocks.len())).expect("list-like");
        assert_eq!(plan.text_color, gray);
        assert_eq!(plan.font_px, 30);
    }

    #[test]
    fn list_unification_exempts_a_large_heading_row() {
        let mut blocks = vec![block_lh(0, 0, 300, 64, 64)];
        let mut colors = vec![[80, 140, 230]];
        for i in 0..8 {
            blocks.push(row(100 + i * 44, 30));
            colors.push([200, 200, 200]);
        }
        let plan =
            plan_list_unification(&blocks, &colors, &same_bg(blocks.len())).expect("list-like");
        assert!(!plan.members[0], "heading keeps its own appearance");
        assert!(plan.members[1..].iter().all(|m| *m));
        assert_eq!(plan.font_px, 30);
        assert_eq!(plan.text_color, [200, 200, 200]);
    }

    #[test]
    fn list_unification_leaves_documents_alone() {
        // A heading over three five-line paragraphs: one row only.
        let blocks = vec![
            block_lh(0, 0, 300, 48, 48),
            block_lh(0, 60, 300, 140, 28),
            block_lh(0, 220, 300, 140, 28),
            block_lh(0, 380, 300, 140, 28),
        ];
        let colors = vec![[0, 0, 0]; 4];
        assert!(plan_list_unification(&blocks, &colors, &same_bg(4)).is_none());
    }

    #[test]
    fn list_unification_needs_enough_rows() {
        let blocks: Vec<Block> = (0..5).map(|i| row(i * 40, 30)).collect();
        let colors = vec![[200, 200, 200]; 5];
        assert!(plan_list_unification(&blocks, &colors, &same_bg(5)).is_none());
    }

    #[test]
    fn list_unification_covers_only_the_rows_among_paragraphs() {
        // Six rows plus six paragraph blocks: the rows still form a
        // list of their own and unify; the paragraphs are not rows
        // and are never members. (An earlier whole-selection
        // dominance rule refused the plan here — and, by the same
        // token, fired on any screen full of unrelated one-line
        // blocks. Membership is per cluster now.)
        let mut blocks: Vec<Block> = (0..6).map(|i| row(i * 40, 30)).collect();
        for i in 0..6 {
            blocks.push(block_lh(0, 300 + i * 160, 300, 140, 28));
        }
        let colors = vec![[200, 200, 200]; 12];
        let plan =
            plan_list_unification(&blocks, &colors, &same_bg(12)).expect("the rows are a list");
        assert!(plan.members[..6].iter().all(|m| *m));
        assert!(plan.members[6..].iter().all(|m| !*m));
    }

    #[test]
    fn list_unification_rejects_two_size_groups() {
        // Half the rows at one size, half at triple: no single
        // cluster is the list.
        let mut blocks = Vec::new();
        for i in 0..4 {
            blocks.push(row(i * 40, 20));
        }
        for i in 0..4 {
            blocks.push(row(200 + i * 70, 60));
        }
        let colors = vec![[200, 200, 200]; 8];
        assert!(plan_list_unification(&blocks, &colors, &same_bg(8)).is_none());
    }

    #[test]
    fn list_unification_rejects_mismatched_inputs() {
        let blocks: Vec<Block> = (0..8).map(|i| row(i * 40, 30)).collect();
        let colors = vec![[200, 200, 200]; 7];
        assert!(plan_list_unification(&blocks, &colors, &same_bg(8)).is_none());
        assert!(plan_list_unification(&blocks, &colors, &same_bg(7)).is_none());
        assert!(plan_list_unification(&[], &[], &[]).is_none());
    }

    #[test]
    fn list_unification_fires_at_exactly_sixty_percent_rows() {
        // 6 rows + 4 paragraphs: the plan fires for the rows.
        let mut blocks: Vec<Block> = (0..6).map(|i| row(i * 40, 30)).collect();
        for i in 0..4 {
            blocks.push(block_lh(0, 300 + i * 160, 300, 140, 28));
        }
        let colors = vec![[200, 200, 200]; 10];
        let plan = plan_list_unification(&blocks, &colors, &same_bg(10)).expect("boundary fires");
        assert_eq!(plan.members.iter().filter(|m| **m).count(), 6);
    }

    #[test]
    fn list_unification_fires_at_exactly_two_thirds_cluster() {
        // 9 rows at one rhythm: 6 at the shared size, 3 far above
        // it. The size cluster is exactly two thirds of the rows,
        // the boundary.
        let mut blocks: Vec<Block> = (0..6).map(|i| row(i * 44, 30)).collect();
        for i in 0..3 {
            blocks.push(row(264 + i * 44, 90));
        }
        let colors = vec![[200, 200, 200]; 9];
        let plan = plan_list_unification(&blocks, &colors, &same_bg(9)).expect("boundary fires");
        assert_eq!(plan.members.iter().filter(|m| **m).count(), 6);
        assert_eq!(plan.font_px, 30);
    }

    #[test]
    fn list_unification_size_band_edges_are_inclusive() {
        // Median 30: a 40px row sits exactly at +1/3 (member), a 41px
        // row just outside (exempt). A row whose height is exactly
        // 1.5x its line height still counts as single-line.
        let mut blocks: Vec<Block> = (0..6).map(|i| row(i * 40, 30)).collect();
        blocks.push(row(300, 40));
        blocks.push(row(360, 41));
        blocks.push(block_lh(0, 420, 300, 45, 30));
        let colors = vec![[200, 200, 200]; 9];
        let plan = plan_list_unification(&blocks, &colors, &same_bg(9)).expect("list-like");
        assert!(plan.members[6], "40px is exactly at the band edge");
        assert!(!plan.members[7], "41px is outside the band");
        assert!(plan.members[8], "height exactly 1.5x line height is a row");
        assert_eq!(plan.font_px, 30);
    }

    #[test]
    fn list_unification_ignores_degenerate_blocks() {
        // Zero line height / zero height blocks are never rows and
        // never panic the planner.
        let mut blocks: Vec<Block> = (0..8).map(|i| row(i * 40, 30)).collect();
        blocks.push(block_lh(0, 400, 300, 0, 0));
        blocks.push(block_lh(0, 440, 300, 30, 0));
        let colors = vec![[200, 200, 200]; 10];
        let plan = plan_list_unification(&blocks, &colors, &same_bg(10)).expect("list-like");
        assert!(!plan.members[8]);
        assert!(!plan.members[9]);
        let zeros: Vec<Block> = (0..8).map(|i| block_lh(0, i * 40, 300, 0, 0)).collect();
        let colors = vec![[200, 200, 200]; 8];
        assert!(plan_list_unification(&zeros, &colors, &same_bg(8)).is_none());
    }

    #[test]
    fn list_unification_does_not_cross_a_vertical_gutter() {
        // Two columns of rows: a sidebar (uniform rhythm) and a
        // main column whose rows sit at irregular pitches. Only the
        // sidebar may unify; under the old whole-selection rule the
        // main column's rows were repainted in the sidebar's color.
        let mut blocks = Vec::new();
        let mut colors = Vec::new();
        for i in 0..7 {
            blocks.push(block_lh(0, i * 44, 200, 30, 30));
            colors.push([200, 200, 200]);
        }
        for y in [0, 60, 300, 380, 700, 790, 1200] {
            blocks.push(block_lh(600, y, 500, 30, 30));
            colors.push([40, 40, 40]);
        }
        let plan = plan_list_unification(&blocks, &colors, &same_bg(blocks.len()))
            .expect("sidebar is a list");
        assert!(plan.members[..7].iter().all(|m| *m));
        assert!(plan.members[7..].iter().all(|m| !*m));
        assert_eq!(plan.text_color, [200, 200, 200]);
    }

    #[test]
    fn list_unification_rejects_irregular_pitch_rows() {
        // One column, one surface, one size — but the vertical
        // rhythm of a document's scattered one-line fragments, not
        // a list's steady beat.
        let ys = [0, 90, 130, 300, 360, 620, 700, 730];
        let blocks: Vec<Block> = ys.iter().map(|&y| row(y, 30)).collect();
        let colors = vec![[200, 200, 200]; 8];
        assert!(plan_list_unification(&blocks, &colors, &same_bg(8)).is_none());
    }

    #[test]
    fn list_unification_rejects_syntax_colored_rows() {
        // Code-like rows: uniform rhythm and surface, but three or
        // more saturated hues (keyword purple, string green,
        // warning yellow) mean the colors carry meaning.
        let palette = [
            [214, 222, 235],
            [199, 146, 234],
            [195, 232, 141],
            [214, 222, 235],
            [227, 179, 65],
            [199, 146, 234],
            [214, 222, 235],
            [195, 232, 141],
        ];
        let blocks: Vec<Block> = (0..8).map(|i| row(i * 44, 30)).collect();
        assert!(plan_list_unification(&blocks, &palette, &same_bg(8)).is_none());
    }

    #[test]
    fn list_unification_excludes_rows_on_a_foreign_background() {
        // Seven rows on the shared dark surface plus three rows of
        // a light tooltip panel at the same x: the tooltip rows are
        // excluded by background, keep their own dark ink, and the
        // list still unifies without them.
        let mut blocks: Vec<Block> = (0..7).map(|i| row(i * 44, 30)).collect();
        let mut colors: Vec<[u8; 3]> = vec![[200, 200, 200]; 7];
        let mut bgs = same_bg(7);
        for i in 0..3 {
            blocks.push(row(308 + i * 44, 30));
            colors.push([30, 30, 30]);
            bgs.push([233, 220, 188]);
        }
        let plan = plan_list_unification(&blocks, &colors, &bgs).expect("list-like");
        assert!(plan.members[..7].iter().all(|m| *m));
        assert!(plan.members[7..].iter().all(|m| !*m));
        assert_eq!(plan.text_color, [200, 200, 200]);
    }

    #[test]
    fn list_unification_never_unifies_across_a_spanning_row() {
        // A toolbar row spanning both panes x-overlaps everything
        // and merges the two panes into one cluster. The panes'
        // rows share heights (aligned layouts do), so the merged
        // cluster fails the rhythm check and no plan is produced —
        // the bridge alone can never repaint two panes in one
        // color. (An earlier width-based exclusion for banner rows
        // was dropped: scaled by the whole selection's median
        // width, it also threw genuine list rows out of clustering
        // whenever a narrow column of badges or numbers dominated
        // the row count.)
        let mut blocks = Vec::new();
        let mut colors = Vec::new();
        blocks.push(block_lh(0, 0, 2400, 30, 30)); // spanning toolbar
        colors.push([200, 200, 200]);
        for i in 0..7 {
            blocks.push(block_lh(0, 60 + i * 44, 200, 30, 30));
            colors.push([200, 200, 200]);
        }
        for i in 0..7 {
            blocks.push(block_lh(600, 60 + i * 44, 500, 30, 30));
            colors.push([40, 40, 40]);
        }
        assert!(plan_list_unification(&blocks, &colors, &same_bg(blocks.len())).is_none());
    }

    #[test]
    fn list_unification_survives_a_narrow_badge_column() {
        // A list beside a column of narrow badge rows: the badges
        // are their own x-cluster and must not drag any shared
        // scale so the list rows fall out of clustering.
        let mut blocks = Vec::new();
        let mut colors = Vec::new();
        for i in 0..7 {
            blocks.push(block_lh(0, i * 44, 120, 30, 30));
            colors.push([200, 200, 200]);
        }
        for y in [0, 90, 150, 300, 390, 700, 760, 1100] {
            blocks.push(block_lh(200, y, 20, 30, 30));
            colors.push([200, 200, 200]);
        }
        let plan = plan_list_unification(&blocks, &colors, &same_bg(blocks.len()))
            .expect("the list still unifies");
        assert!(plan.members[..7].iter().all(|m| *m));
        assert!(plan.members[7..].iter().all(|m| !*m));
    }

    #[test]
    fn list_unification_rejects_rows_sharing_a_height() {
        // Two blocks at (nearly) the same y — cells of one grid row
        // with a couple of px of OCR jitter — are not list rows,
        // even inside an otherwise rhythmic column.
        let mut blocks: Vec<Block> = (0..6).map(|i| row(i * 44, 30)).collect();
        blocks.push(block_lh(150, 2, 300, 30, 30));
        let colors = vec![[200, 200, 200]; 7];
        assert!(plan_list_unification(&blocks, &colors, &same_bg(7)).is_none());
    }

    #[test]
    fn list_unification_rejects_mid_spread_syntax_colors() {
        // Three hues in the 40..59 channel-spread band (the range
        // the lowered saturation threshold was chosen for),
        // pairwise distant: still code, not a list.
        let palette = [
            [110, 55, 55],
            [55, 110, 55],
            [55, 55, 110],
            [110, 55, 55],
            [55, 110, 55],
            [55, 55, 110],
            [110, 55, 55],
            [55, 110, 55],
        ];
        let blocks: Vec<Block> = (0..8).map(|i| row(i * 44, 30)).collect();
        assert!(plan_list_unification(&blocks, &palette, &same_bg(8)).is_none());
    }

    #[test]
    fn list_unification_rejects_dark_syntax_colors_on_light() {
        // Light-theme syntax shades are darker and less vivid
        // (channel spread ~55) than dark-theme ones, but three
        // mutually distant hues still mark the rows as code.
        let palette = [
            [30, 40, 110],
            [30, 100, 40],
            [140, 60, 60],
            [30, 40, 110],
            [30, 100, 40],
            [140, 60, 60],
            [30, 40, 110],
            [30, 100, 40],
        ];
        let blocks: Vec<Block> = (0..8).map(|i| row(i * 44, 30)).collect();
        assert!(plan_list_unification(&blocks, &palette, &same_bg(8)).is_none());
    }

    fn block_lh(x: i32, y: i32, w: i32, h: i32, line_height: i32) -> Block {
        Block {
            x,
            y,
            w,
            h,
            text: String::new(),
            line_height,
        }
    }

    #[test]
    fn cover_grows_up_by_a_quarter_line_height_and_down_by_a_tenth() {
        // line_height 40: pad_top 10, pad_bottom 4.
        let b = block_lh(10, 100, 200, 80, 40);
        let c = cover_rect(&b, None, None, 400, 400);
        assert_eq!((c.x, c.y, c.w, c.h), (10, 90, 200, 94));
    }

    #[test]
    fn cover_pads_are_clamped() {
        // line_height 8: raw pads 2 and 0 -> clamped to 2 and 1.
        let b = block_lh(10, 100, 200, 80, 8);
        let c = cover_rect(&b, None, None, 400, 400);
        assert_eq!((c.y, c.h), (98, 83));
        // line_height 200: raw pads 50 and 20 -> clamped to 12 and 6.
        let b = block_lh(10, 100, 200, 80, 200);
        let c = cover_rect(&b, None, None, 400, 400);
        assert_eq!((c.y, c.h), (88, 98));
    }

    #[test]
    fn cover_never_crosses_into_the_previous_block() {
        // Previous block ends 5 px above this block's top: the 10 px
        // top pad shrinks to 5.
        let b = block_lh(10, 100, 200, 80, 40);
        let c = cover_rect(&b, Some(95), None, 400, 400);
        assert_eq!(c.y, 95);
        // Previous block already touching: no upward growth at all.
        let c = cover_rect(&b, Some(100), None, 400, 400);
        assert_eq!(c.y, 100);
        // Previous block overlapping (adversarial): still no growth.
        let c = cover_rect(&b, Some(120), None, 400, 400);
        assert_eq!(c.y, 100);
    }

    #[test]
    fn cover_never_crosses_the_next_block_or_the_image_edges() {
        let b = block_lh(10, 100, 200, 80, 40);
        // Next block starts 2 px below this block's bottom (180).
        let c = cover_rect(&b, None, Some(182), 400, 400);
        assert_eq!(c.y + c.h, 182);
        // Block at the very top of the image: no upward growth.
        let b = block_lh(10, 0, 200, 80, 40);
        let c = cover_rect(&b, None, None, 400, 400);
        assert_eq!(c.y, 0);
        // Block ending at the image bottom: no downward growth.
        let b = block_lh(10, 320, 200, 80, 40);
        let c = cover_rect(&b, None, None, 400, 400);
        assert_eq!(c.y + c.h, 400);
    }

    #[test]
    fn cover_contains_the_original_block() {
        let b = block_lh(50, 60, 120, 44, 22);
        let c = cover_rect(&b, None, None, 400, 400);
        assert!(c.x <= b.x && c.y <= b.y);
        assert!(c.x + c.w >= b.x + b.w && c.y + c.h >= b.y + b.h);
        assert_eq!(c.line_height, b.line_height);
    }

    // ---------- cover analysis ----------

    #[test]
    fn analyze_cover_sizes_the_gradient_fill_to_the_cover() {
        // Vertical gradient (non-flat) over 100x100; block 20x10 at
        // (10, 40) with line_height 20 -> cover pads 5 up / 2 down.
        let img = image(100, 100, |_x, y| {
            let v = (y * 255 / 99) as u8;
            [v, v, v]
        });
        let b = block_lh(10, 40, 20, 10, 20);
        let cover = cover_rect(&b, None, None, 100, 100);
        assert_eq!((cover.y, cover.h), (35, 17));
        let a = analyze_cover(&img, 100, 100, &b, &cover);
        let BgFill::Gradient(fill) = a.bg else {
            panic!("expected gradient fill, got {:?}", a.bg);
        };
        assert_eq!(fill.len(), (20 * 17 * 4) as usize);
    }

    #[test]
    fn analyze_cover_samples_ink_from_the_original_block_only() {
        // Flat white 100x100. The block (10,40,20,10) holds RED ink.
        // BLUE junk sits in the cover's top ring (rows 35..40) — the
        // ring the cover adds above the block. The text color must
        // come from the block's red ink, never from the ring's blue.
        let img = image(100, 100, |x, y| {
            if (35..40).contains(&y) && (10..30).contains(&x) {
                [0, 0, 200]
            } else if (40..50).contains(&y) && (10..30).contains(&x) && (x + y) % 3 == 0 {
                [200, 0, 0]
            } else {
                [255, 255, 255]
            }
        });
        let b = block_lh(10, 40, 20, 10, 20);
        let cover = cover_rect(&b, None, None, 100, 100);
        let a = analyze_cover(&img, 100, 100, &b, &cover);
        assert_eq!(a.text_color, [200, 0, 0]);
    }

    // ---------- cover extension to lost glyphs ----------

    const INK: [u8; 3] = [10, 10, 10];
    const PAPER: [u8; 3] = [255, 255, 255];

    #[test]
    fn extension_follows_a_crossing_glyph_and_a_detached_letter() {
        // 300x120 white. Block (20,40,100,30) lh 30 -> cover x 20..120.
        // A glyph crosses the right edge (ink 100..120, rows 45..65)
        // and a detached letter sits at 126..140, rows 42..62 (blank
        // gap of 6 columns, within the half-line-height tolerance).
        let img = image(300, 120, |x, y| {
            let glyph = (100..120).contains(&x) && (45..66).contains(&y);
            let letter = (126..140).contains(&x) && (42..63).contains(&y);
            if glyph || letter {
                INK
            } else {
                PAPER
            }
        });
        let b = block_lh(20, 40, 100, 30, 30);
        let cover = cover_rect(&b, None, None, 300, 120);
        assert_eq!(cover.x + cover.w, 120);
        let ext = extend_cover_to_ink(&img, 300, 120, &b, &cover, None, None);
        // Last ink column 139, plus one margin column.
        assert_eq!(ext.x + ext.w, 141);
        assert_eq!(ext.x, cover.x);
    }

    #[test]
    fn extension_stops_at_a_wide_blank_gap() {
        // Same crossing glyph, but the detached letter starts 25
        // blank columns past the edge (gap tolerance is 15).
        let img = image(300, 120, |x, y| {
            let glyph = (100..120).contains(&x) && (45..66).contains(&y);
            let letter = (145..160).contains(&x) && (42..63).contains(&y);
            if glyph || letter {
                INK
            } else {
                PAPER
            }
        });
        let b = block_lh(20, 40, 100, 30, 30);
        let cover = cover_rect(&b, None, None, 300, 120);
        let ext = extend_cover_to_ink(&img, 300, 120, &b, &cover, None, None);
        assert_eq!(ext.x + ext.w, 120);
    }

    #[test]
    fn extension_needs_ink_crossing_the_edge() {
        // Ink exists only well inside the block: nothing leaks, so
        // the cover must not move even though ink is nearby.
        let img = image(300, 120, |x, y| {
            if (30..60).contains(&x) && (45..66).contains(&y) {
                INK
            } else {
                PAPER
            }
        });
        let b = block_lh(20, 40, 100, 30, 30);
        let cover = cover_rect(&b, None, None, 300, 120);
        let ext = extend_cover_to_ink(&img, 300, 120, &b, &cover, None, None);
        assert_eq!((ext.x, ext.w), (cover.x, cover.w));
    }

    #[test]
    fn extension_is_capped_by_the_neighbour_limit() {
        // The detached letter would take the cover to 141, but the
        // next block starts at x=130.
        let img = image(300, 120, |x, y| {
            let glyph = (100..120).contains(&x) && (45..66).contains(&y);
            let letter = (126..140).contains(&x) && (42..63).contains(&y);
            if glyph || letter {
                INK
            } else {
                PAPER
            }
        });
        let b = block_lh(20, 40, 100, 30, 30);
        let cover = cover_rect(&b, None, None, 300, 120);
        let ext = extend_cover_to_ink(&img, 300, 120, &b, &cover, None, Some(130));
        assert_eq!(ext.x + ext.w, 130);
    }

    #[test]
    fn extension_ignores_hairline_rules() {
        // Horizontal hairlines every 4 rows stepping 255 -> 215 (a
        // 40-step, below the 80 threshold): the scan must not chase
        // them past the edge.
        let img = image(300, 120, |x, y| {
            if (100..120).contains(&x) && (45..66).contains(&y) {
                INK
            } else if y % 4 == 0 {
                [215, 215, 215]
            } else {
                PAPER
            }
        });
        let b = block_lh(20, 40, 100, 30, 30);
        let cover = cover_rect(&b, None, None, 300, 120);
        let ext = extend_cover_to_ink(&img, 300, 120, &b, &cover, None, None);
        assert_eq!(ext.x + ext.w, 120);
    }

    #[test]
    fn extension_mirrors_to_the_left() {
        // A glyph crosses the left edge (ink 10..25, block starts at
        // 20) and a detached letter sits at 2..7 (blank gap of 12
        // columns from the edge... measured from the last outside
        // column the walk crosses 12 blank columns, within 15).
        let img = image(300, 120, |x, y| {
            let glyph = (10..25).contains(&x) && (45..66).contains(&y);
            let letter = (2..7).contains(&x) && (42..63).contains(&y);
            if glyph || letter {
                INK
            } else {
                PAPER
            }
        });
        let b = block_lh(20, 40, 100, 30, 30);
        let cover = cover_rect(&b, None, None, 300, 120);
        assert_eq!(cover.x, 20);
        let ext = extend_cover_to_ink(&img, 300, 120, &b, &cover, None, None);
        // Last ink column 2, minus one margin column.
        assert_eq!(ext.x, 1);
        assert_eq!(ext.x + ext.w, cover.x + cover.w);
    }

    // ---------- icon words at OCR intake ----------

    /// A line carrying the given words, its rectangle the union of
    /// theirs (what `recognize_lines_en` would build).
    fn line_with_words(words: Vec<crate::ocr::OcrWord>) -> OcrLine {
        let left = words.iter().map(|w| w.x).min().unwrap_or(0);
        let top = words.iter().map(|w| w.y).min().unwrap_or(0);
        let right = words.iter().map(|w| w.x + w.w).max().unwrap_or(0);
        let bottom = words.iter().map(|w| w.y + w.h).max().unwrap_or(0);
        OcrLine {
            text: words
                .iter()
                .map(|w| w.text.as_str())
                .collect::<Vec<_>>()
                .join(" "),
            x: left,
            y: top,
            w: right - left,
            h: bottom - top,
            words,
        }
    }

    #[test]
    fn multicolor_logo_word_is_dropped() {
        // The "A" word's rectangle is filled with a many-hued
        // gradient (a logo); the real word beside it is plain cream
        // glyphs on the page background.
        let img = image(200, 60, |x, y| {
            if (10..42).contains(&x) && (10..40).contains(&y) {
                [
                    ((x * 8) % 256) as u8,
                    ((y * 8) % 256) as u8,
                    (((x + y) * 8) % 256) as u8,
                ]
            } else if (60..110).contains(&x) && (14..36).contains(&y) && (x + y) % 3 == 0 {
                [235, 219, 178]
            } else {
                [56, 53, 51]
            }
        });
        let line = line_with_words(vec![
            word("A", 10, 10, 32, 30),
            word("Test", 60, 14, 50, 22),
        ]);
        let (cleaned, dropped) = drop_icon_words(&img, 200, 60, vec![line]);
        assert_eq!(cleaned.len(), 1);
        assert_eq!(cleaned[0].text, "Test");
        assert_eq!((cleaned[0].x, cleaned[0].w), (60, 50));
        // The dropped word's rectangle is the contract the caller
        // registers as an obstacle.
        assert_eq!(dropped.len(), 1);
        assert_eq!(dropped[0].text, "A");
        assert_eq!(
            (dropped[0].x, dropped[0].y, dropped[0].w, dropped[0].h),
            (10, 10, 32, 30)
        );
    }

    #[test]
    fn gold_gradient_digit_word_survives() {
        // A game UI's gold digit: a one-hue vertical gradient. It
        // fragments into far more color buckets than a small logo
        // does, but every saturated pixel sits in the yellow-orange
        // hue family (arc <= 2), so the hue test must keep it —
        // dropping it would eat real content ("Cost: 4").
        let img = image(200, 60, |x, y| {
            if (10..42).contains(&x) && (10..40).contains(&y) {
                let t = (y - 10) as f64 / 29.0;
                [
                    (150.0 + 95.0 * t) as u8,
                    (95.0 + 110.0 * t) as u8,
                    (25.0 + 65.0 * t) as u8,
                ]
            } else if (60..110).contains(&x) && (14..36).contains(&y) && (x + y) % 3 == 0 {
                [235, 219, 178]
            } else {
                [56, 53, 51]
            }
        });
        let line = line_with_words(vec![
            word("4", 10, 10, 32, 30),
            word("Test", 60, 14, 50, 22),
        ]);
        let (cleaned, dropped) = drop_icon_words(&img, 200, 60, vec![line]);
        assert_eq!(cleaned.len(), 1);
        assert_eq!(cleaned[0].text, "4 Test");
        assert!(dropped.is_empty());
    }

    #[test]
    fn button_glyph_word_on_a_foreign_disc_is_dropped() {
        // The "'t" word sits on a flat disc fill (77,73,66) that is
        // barely different from the page (56,53,51) — contrast
        // ~1.35 — while its glyph is the page's own cream.
        let img = image(200, 70, |x, y| {
            let in_disc = (100..164).contains(&x) && (5..59).contains(&y);
            let glyph = (122..142).contains(&x) && (20..42).contains(&y) && (x + y) % 2 == 0;
            let word_ink = (10..70).contains(&x) && (20..42).contains(&y) && (x + y) % 3 == 0;
            if glyph || word_ink {
                [235, 219, 178]
            } else if in_disc {
                [77, 73, 66]
            } else {
                [56, 53, 51]
            }
        });
        let line = line_with_words(vec![
            word("High", 10, 20, 60, 22),
            word("'t", 122, 20, 20, 22),
        ]);
        let (cleaned, dropped) = drop_icon_words(&img, 200, 70, vec![line]);
        assert_eq!(cleaned.len(), 1);
        assert_eq!(cleaned[0].text, "High");
        assert_eq!((cleaned[0].x, cleaned[0].w), (10, 60));
        assert_eq!(dropped.len(), 1);
        assert_eq!(dropped[0].text, "'t");
        assert_eq!(
            (dropped[0].x, dropped[0].y, dropped[0].w, dropped[0].h),
            (122, 20, 20, 22)
        );
    }

    #[test]
    fn one_char_word_on_a_small_chip_survives() {
        // A real "a" on a small local highlight chip: the chip
        // fill (66,62,58) is flat around the word, visibly off the
        // page (40,40,40) yet low-contrast against it — every
        // inner-ring test for a foreign surface passes. Only the
        // surface's extent gives it away: the chip ends a few
        // pixels out, where a button disc would still be going.
        let img = image(240, 60, |x, y| {
            let chip = (16..38).contains(&x) && (16..41).contains(&y);
            let a_ink = (20..34).contains(&x) && (20..37).contains(&y) && (x + y) % 3 == 0;
            let w_ink = (60..100).contains(&x) && (20..37).contains(&y) && (x + y) % 3 == 0;
            if a_ink || w_ink {
                [235, 219, 178]
            } else if chip {
                [66, 62, 58]
            } else {
                [40, 40, 40]
            }
        });
        let line = line_with_words(vec![
            word("a", 20, 20, 14, 17),
            word("word", 60, 20, 40, 17),
        ]);
        let (cleaned, dropped) = drop_icon_words(&img, 240, 60, vec![line]);
        assert_eq!(cleaned.len(), 1);
        assert_eq!(cleaned[0].text, "a word");
        assert!(dropped.is_empty());
    }

    #[test]
    fn sepia_gradient_letter_word_survives() {
        // A sepia display letter: a one-hue (orange-brown)
        // gradient, saturated throughout. The hue arc stays at
        // one sector, so the word is text, not a logo.
        let img = image(200, 80, |x, y| {
            if (10..38).contains(&x) && (10..58).contains(&y) {
                let t = (y - 10) as f64 / 47.0;
                [
                    (120.0 + 70.0 * t) as u8,
                    (70.0 + 60.0 * t) as u8,
                    (35.0 + 45.0 * t) as u8,
                ]
            } else if (60..110).contains(&x) && (14..36).contains(&y) && (x + y) % 3 == 0 {
                [235, 219, 178]
            } else {
                [56, 53, 51]
            }
        });
        let line = line_with_words(vec![
            word("S", 10, 10, 28, 48),
            word("Test", 60, 14, 50, 22),
        ]);
        let (cleaned, dropped) = drop_icon_words(&img, 200, 80, vec![line]);
        assert_eq!(cleaned.len(), 1);
        assert_eq!(cleaned[0].text, "S Test");
        assert!(dropped.is_empty());
    }

    #[test]
    fn real_one_letter_words_and_symbols_survive() {
        // "a", "I" and "@" are single-hue glyphs on their own
        // background: nothing about their pixels says "icon".
        let img = image(240, 60, |x, y| {
            let a = (10..24).contains(&x) && (10..27).contains(&y) && (x + y) % 3 == 0;
            let cap_i = (60..68).contains(&x) && (10..30).contains(&y) && (x + y) % 3 == 0;
            let at = (110..134).contains(&x) && (10..36).contains(&y) && (x + y) % 3 == 0;
            if a || cap_i || at {
                [235, 219, 178]
            } else {
                [40, 40, 40]
            }
        });
        let lines = vec![
            line_with_words(vec![
                word("a", 10, 10, 14, 17),
                word("word", 40, 10, 40, 17),
            ]),
            line_with_words(vec![word("I", 60, 10, 8, 20)]),
            line_with_words(vec![
                word("@", 110, 10, 24, 26),
                word("files", 150, 10, 40, 26),
            ]),
        ];
        let (cleaned, _) = drop_icon_words(&img, 240, 60, lines.clone());
        assert_eq!(cleaned, lines);
    }

    #[test]
    fn icon_only_line_disappears_and_wordless_lines_pass_through() {
        let img = image(120, 60, |x, y| {
            if (10..42).contains(&x) && (10..40).contains(&y) {
                [
                    ((x * 8) % 256) as u8,
                    ((y * 8) % 256) as u8,
                    (((x + y) * 8) % 256) as u8,
                ]
            } else {
                [56, 53, 51]
            }
        });
        let icon_line = line_with_words(vec![word("A", 10, 10, 32, 30)]);
        let plain = line("plain text", 10, 45, 80, 12);
        let (cleaned, _) = drop_icon_words(&img, 120, 60, vec![icon_line, plain.clone()]);
        assert_eq!(cleaned, vec![plain]);
    }

    // ---------- frame-shaped icon words (F-A) ----------

    #[test]
    fn frame_shaped_app_mark_is_dropped() {
        // Measured on the whole-screen fixture (the app mark read
        // as "(E)"): a rounded square outline with a letter inside,
        // 14x14 on a 14px line — every edge covered, void 0.29.
        let img = image(80, 40, |x, y| {
            let in_sq = (10..24).contains(&x) && (10..24).contains(&y);
            let border = in_sq && (x < 12 || x >= 22 || y < 12 || y >= 22);
            let inner_e = (15..20).contains(&x)
                && (13..21).contains(&y)
                && (x < 16 || y < 14 || (16..18).contains(&y) || y >= 20);
            if border || inner_e {
                [200, 200, 200]
            } else {
                [30, 30, 30]
            }
        });
        let line = line_with_words(vec![
            word("(E)", 10, 10, 14, 14),
            word("T3", 43, 10, 16, 14),
            word("code", 63, 10, 20, 14),
        ]);
        let (lines, dropped) = drop_icon_words(&img, 80, 40, vec![line]);
        assert_eq!(dropped.len(), 1);
        assert_eq!(dropped[0].text, "(E)");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "T3 code");
        assert_eq!(lines[0].x, 43);
    }

    #[test]
    fn frame_shaped_folder_word_is_dropped() {
        // The folder read as "D" on the measured screen: the
        // folder outline IS the glyph — straight sides, flat top
        // and bottom. 12x10 on a 10px line; void 0.34 measured.
        let img = image(120, 40, |x, y| {
            let border = (10..22).contains(&x)
                && (10..20).contains(&y)
                && (x < 12 || x >= 20 || y < 12 || y >= 18);
            if border {
                [200, 200, 200]
            } else {
                [30, 30, 30]
            }
        });
        let line = line_with_words(vec![
            word("D", 10, 10, 12, 10),
            word("Current", 28, 10, 40, 10),
            word("checkout", 71, 10, 45, 10),
        ]);
        let (lines, dropped) = drop_icon_words(&img, 120, 40, vec![line]);
        assert_eq!(dropped.len(), 1);
        assert_eq!(dropped[0].text, "D");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "Current checkout");
    }

    #[test]
    fn ring_shaped_zero_glyph_is_kept() {
        // A real "0" is a ring too, but its strokes are curved:
        // the ring touches the word rectangle's edges only near
        // the middle of each side, so no three edges reach 0.80
        // coverage. Drawn as an ellipse outline 12x14.
        let img = image(60, 40, |x, y| {
            let (cx, cy) = ((x as f64 - 15.5) / 5.5, (y as f64 - 16.5) / 6.5);
            let r = (cx * cx + cy * cy).sqrt();
            if (0.62..=1.0).contains(&r) {
                [220, 220, 220]
            } else {
                [30, 30, 30]
            }
        });
        let line = line_with_words(vec![
            word("0", 10, 10, 12, 14),
            word("items", 26, 10, 28, 14),
        ]);
        let (lines, dropped) = drop_icon_words(&img, 60, 40, vec![line]);
        assert!(dropped.is_empty());
        assert_eq!(lines[0].text, "0 items");
    }

    #[test]
    fn umlaut_glyph_is_kept_by_the_frame_test() {
        // The measured trap for hollow-shape tests: a real "Ö" in
        // a code sample is hollow like a ring (void 0.36) — but
        // curved, so its edges never reach frame coverage.
        let img = image(60, 40, |x, y| {
            let (cx, cy) = ((x as f64 - 15.5) / 5.5, (y as f64 - 18.5) / 6.5);
            let r = (cx * cx + cy * cy).sqrt();
            let dots = ((13..15).contains(&x) || (17..19).contains(&x)) && (10..12).contains(&y);
            if (0.62..=1.0).contains(&r) || dots {
                [220, 220, 220]
            } else {
                [30, 30, 30]
            }
        });
        let line = line_with_words(vec![
            word("Ö", 10, 10, 12, 16),
            word("test", 26, 12, 22, 12),
        ]);
        let (lines, dropped) = drop_icon_words(&img, 60, 40, vec![line]);
        assert!(dropped.is_empty());
        assert_eq!(lines[0].text, "Ö test");
    }

    #[test]
    fn stem_letter_encloses_no_void_and_is_kept() {
        // "I" hugs all four edges at full coverage — the stem
        // crosses both side bands, the serifs span the top and
        // bottom bands — but it is solid: it encloses no void,
        // so the frame test's void term is the only thing that
        // keeps it, and this test pins exactly that.
        let img = image(50, 40, |x, y| {
            let stem = (13..16).contains(&x) && (10..24).contains(&y);
            let serifs = (12..17).contains(&x) && ((10..12).contains(&y) || (22..24).contains(&y));
            if stem || serifs {
                [220, 220, 220]
            } else {
                [30, 30, 30]
            }
        });
        let line = line_with_words(vec![word("I", 12, 10, 5, 14), word("am", 23, 10, 16, 14)]);
        let (lines, dropped) = drop_icon_words(&img, 50, 40, vec![line]);
        assert!(dropped.is_empty());
        assert_eq!(lines[0].text, "I am");
    }

    #[test]
    fn real_d_glyph_is_kept_by_the_frame_test() {
        // A real "D": the stem covers the left edge fully, but
        // the curved bowl touches the other three edges only
        // near their midpoints — one edge at frame coverage, not
        // three, however hollow the counter is.
        let img = image(60, 40, |x, y| {
            let (cx, cy) = ((x as f64 - 15.5) / 5.5, (y as f64 - 16.5) / 6.5);
            let r = (cx * cx + cy * cy).sqrt();
            let bowl = (0.62..=1.0).contains(&r) && x >= 10;
            let stem = (10..13).contains(&x) && (10..24).contains(&y);
            if bowl || stem {
                [220, 220, 220]
            } else {
                [30, 30, 30]
            }
        });
        let line = line_with_words(vec![
            word("D", 10, 10, 12, 14),
            word("items", 26, 10, 28, 14),
        ]);
        let (lines, dropped) = drop_icon_words(&img, 60, 40, vec![line]);
        assert!(dropped.is_empty());
        assert_eq!(lines[0].text, "D items");
    }

    #[test]
    fn frame_below_the_height_ratio_is_kept() {
        // The app-mark frame drawn at 0.7 of its line's height
        // (a tall neighbour sets the line height): the frame
        // test's height term keeps it — measured icons span
        // 0.95-1.0 of their line, real capitals ~0.7.
        let img = image(80, 40, |x, y| {
            let in_sq = (10..24).contains(&x) && (13..27).contains(&y);
            let border = in_sq && (x < 12 || x >= 22 || y < 15 || y >= 25);
            if border {
                [200, 200, 200]
            } else {
                [30, 30, 30]
            }
        });
        let line = line_with_words(vec![
            word("(E)", 10, 13, 14, 14),
            word("Tall", 30, 10, 20, 20),
        ]);
        let (lines, dropped) = drop_icon_words(&img, 80, 40, vec![line]);
        assert!(dropped.is_empty());
        assert_eq!(lines[0].text, "(E) Tall");
    }

    // ---------- edge detachment (F-B) ----------

    /// Flat dark canvas for the detachment tests: the verdicts
    /// are geometric (plus, for two-word lines, the enclosed-void
    /// share), so only the candidate's own pixels are drawn.
    fn detach_canvas() -> Vec<u8> {
        image(1000, 60, |_, _| [25, 25, 28])
    }

    #[test]
    fn edge_detach_removes_absorbed_app_mark() {
        // "(E) T3 code" at the measured geometry (line height 14,
        // gap 19, tightest other gap 4): the frame test already
        // convicts this token on real pixels; with a blank canvas
        // only the spacing evidence remains, and it must convict
        // too — the two routes back each other up.
        let img = detach_canvas();
        let line = line_with_words(vec![
            word("(E)", 21, 15, 14, 14),
            word("T3", 54, 15, 16, 14),
            word("code", 74, 15, 30, 14),
        ]);
        let (lines, detached) = detach_edge_icon_words(&img, 1000, 60, vec![line]);
        assert_eq!(detached.len(), 1);
        assert_eq!(detached[0].text, "(E)");
        assert_eq!(lines[0].text, "T3 code");
        assert_eq!(lines[0].x, 54);
    }

    #[test]
    fn edge_detach_removes_branch_mark_read_as_to() {
        // "to main Full access" at the measured geometry: the
        // branch icon's gap (8) is 2.7x the tightest real gap (3)
        // on a 10px line. The token has a two-letter run, so the
        // intake suspect gate never even pixel-tests it.
        let img = detach_canvas();
        let line = line_with_words(vec![
            word("to", 795, 20, 10, 10),
            word("main", 813, 20, 22, 10),
            word("Full", 874, 20, 20, 10),
            word("access", 897, 20, 30, 10),
        ]);
        let (lines, detached) = detach_edge_icon_words(&img, 1000, 60, vec![line]);
        assert_eq!(detached.len(), 1);
        assert_eq!(detached[0].text, "to");
        assert_eq!(lines[0].text, "main Full access");
    }

    #[test]
    fn edge_detach_two_word_line_needs_the_void() {
        // The magnifier read as "Q" beside "Search": a two-word
        // line, so no comparison gap exists — the gap alone
        // (10px on a 14px line) must not convict; the ring's
        // enclosed void (0.33 measured) completes the evidence.
        // Drawn as a ring outline with a handle stroke.
        let img = image(120, 40, |x, y| {
            let (cx, cy) = ((x as f64 - 15.5) / 5.5, (y as f64 - 15.5) / 5.5);
            let r = (cx * cx + cy * cy).sqrt();
            let ring = (0.78..=1.02).contains(&r);
            let handle = (19..24).contains(&x) && x - 19 == y - 19 && (19..24).contains(&y);
            if ring || handle {
                [200, 200, 200]
            } else {
                [25, 25, 28]
            }
        });
        let line = line_with_words(vec![
            word("Q", 10, 10, 14, 14),
            word("Search", 34, 10, 36, 14),
        ]);
        let (lines, detached) = detach_edge_icon_words(&img, 120, 40, vec![line]);
        assert_eq!(detached.len(), 1);
        assert_eq!(detached[0].text, "Q");
        assert_eq!(lines[0].text, "Search");
    }

    #[test]
    fn edge_detach_keeps_a_real_a_before_search() {
        // The same two-word geometry with a real "A" drawn in
        // (two strokes and a crossbar): the strokes enclose no
        // void in this drawing, and measured real "A"s stay at
        // or under 0.13 — far under the 0.25 gate, so the word
        // stays.
        let img = image(120, 40, |x, y| {
            let t = (23 - y) * 3 / 7;
            let left = (10..13).contains(&x) && x - 10 <= t + 1;
            let right = (18..21).contains(&x) && 20 - x <= t + 1;
            let bar = (13..18).contains(&x) && (17..19).contains(&y);
            if (left || right || bar) && (10..24).contains(&y) {
                [200, 200, 200]
            } else {
                [25, 25, 28]
            }
        });
        let line = line_with_words(vec![
            word("A", 10, 10, 12, 14),
            word("Search", 32, 10, 36, 14),
        ]);
        let (lines, detached) = detach_edge_icon_words(&img, 120, 40, vec![line]);
        assert!(detached.is_empty());
        assert_eq!(lines[0].text, "A Search");
    }

    #[test]
    fn edge_detach_keeps_bullets_and_numeric_tokens() {
        // A bullet is a symbol, not a word: it never faces the
        // test. A leading "-1" is real text (a cost), protected
        // by the letter requirement.
        let img = detach_canvas();
        let bullet = line_with_words(vec![
            word("•", 10, 10, 6, 14),
            word("Item", 30, 10, 24, 14),
            word("one", 58, 10, 20, 14),
        ]);
        let cost = line_with_words(vec![
            word("-1", 10, 30, 14, 14),
            word("Iron", 40, 30, 24, 14),
            word("and", 68, 30, 20, 14),
            word("Obsidian", 92, 30, 44, 14),
            word("costs", 140, 30, 28, 14),
        ]);
        let (lines, detached) = detach_edge_icon_words(&img, 1000, 60, vec![bullet, cost]);
        assert!(detached.is_empty());
        assert_eq!(lines[0].text, "• Item one");
        assert_eq!(lines[1].text, "-1 Iron and Obsidian costs");
    }

    #[test]
    fn edge_detach_keeps_tightly_spaced_table_token() {
        // A real table row ("USB Cable 1m") at its measured
        // geometry: the trailing "1m" gap is 17px where the test
        // would require 32 — real data spacing, kept.
        let img = detach_canvas();
        let line = line_with_words(vec![
            word("USB", 133, 10, 90, 32),
            word("Cable", 239, 10, 117, 33),
            word("1m", 373, 10, 59, 32),
        ]);
        let (lines, detached) = detach_edge_icon_words(&img, 1000, 60, vec![line]);
        assert!(detached.is_empty());
        assert_eq!(lines[0].text, "USB Cable 1m");
    }

    #[test]
    fn edge_detach_keeps_code_sample_trailing_token() {
        // A compiler warning line ending in "'x" at its measured
        // geometry: gap 39 where 64 is required. The apostrophe
        // token is real code text, kept.
        let img = detach_canvas();
        let line = line_with_words(vec![
            word("warning:", 60, 10, 210, 43),
            word("unused", 312, 10, 159, 33),
            word("variable", 503, 10, 217, 34),
            word("'x", 759, 10, 44, 33),
        ]);
        let (lines, detached) = detach_edge_icon_words(&img, 1000, 60, vec![line]);
        assert!(detached.is_empty());
        assert_eq!(lines[0].text, "warning: unused variable 'x");
    }

    #[test]
    fn edge_detach_removes_trailing_chevron() {
        // A dropdown chevron read as "v" at the end of a game
        // title line, at its measured geometry: gap 14 where the
        // tightest real gap is 6. The glyph IS a chevron (verified
        // against the real pixels) — detaching is the fix, not a
        // false positive.
        let img = detach_canvas();
        let line = line_with_words(vec![
            word("Symphony", 33, 10, 124, 25),
            word("of", 165, 10, 24, 20),
            word("War", 195, 10, 46, 19),
            word("2", 249, 10, 13, 19),
            word("v", 276, 16, 14, 8),
        ]);
        let (lines, detached) = detach_edge_icon_words(&img, 1000, 60, vec![line]);
        assert_eq!(detached.len(), 1);
        assert_eq!(detached[0].text, "v");
        assert_eq!(lines[0].text, "Symphony of War 2");
    }

    #[test]
    fn edge_detach_keeps_ordinary_two_word_line() {
        // "In stock": a two-letter leading word at normal word
        // spacing — the gap (0.36 of the line height) is nowhere
        // near the two-word bar, and no void is even consulted.
        let img = detach_canvas();
        let line = line_with_words(vec![
            word("In", 10, 10, 12, 14),
            word("stock", 27, 10, 30, 14),
        ]);
        let (lines, detached) = detach_edge_icon_words(&img, 1000, 60, vec![line]);
        assert!(detached.is_empty());
        assert_eq!(lines[0].text, "In stock");
    }

    #[test]
    fn edge_detach_passes_wordless_and_single_word_lines_through() {
        let img = detach_canvas();
        let bare = line("plain", 5, 5, 30, 12);
        let single = line_with_words(vec![word("Q", 10, 30, 14, 14)]);
        let (lines, detached) = detach_edge_icon_words(&img, 1000, 60, vec![bare, single]);
        assert!(detached.is_empty());
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1].text, "Q");
    }

    #[test]
    fn edge_detach_requires_a_real_word_remainder() {
        // "Q" floats at an icon's distance from a bullet, and
        // the gap evidence alone (gap 20 against a base of 4)
        // would convict it — the only thing that keeps it is
        // the remainder protection: nothing with a real-word
        // run may be removed to leave symbols and a lone letter.
        let img = detach_canvas();
        let line = line_with_words(vec![
            word("Q", 10, 10, 14, 14),
            word("•", 44, 10, 6, 14),
            word("x", 54, 10, 8, 14),
        ]);
        let (lines, detached) = detach_edge_icon_words(&img, 1000, 60, vec![line]);
        assert!(detached.is_empty());
        assert_eq!(lines[0].text, "Q • x");
    }

    #[test]
    fn edge_detach_both_edges_keep_a_symbol_only_middle() {
        // Both edges pass their individual verdicts ("to" sees
        // "go" as its remainder, "go" sees "to"), but detaching
        // both would leave only symbols — the joint re-check
        // suppresses both.
        let img = detach_canvas();
        let line = line_with_words(vec![
            word("to", 10, 10, 10, 14),
            word("-", 40, 10, 4, 14),
            word("/", 50, 10, 4, 14),
            word("go", 74, 10, 14, 14),
        ]);
        let (lines, detached) = detach_edge_icon_words(&img, 1000, 60, vec![line]);
        assert!(detached.is_empty());
        assert_eq!(lines[0].text, "to - / go");
    }

    #[test]
    fn edge_detach_both_edges_with_a_real_middle() {
        // The positive counterpart: both edges detach when the
        // middle keeps a real word.
        let img = detach_canvas();
        let line = line_with_words(vec![
            word("to", 10, 10, 10, 14),
            word("main", 40, 10, 22, 14),
            word("Full", 68, 10, 20, 14),
            word("v", 108, 10, 10, 14),
        ]);
        let (lines, detached) = detach_edge_icon_words(&img, 1000, 60, vec![line]);
        assert_eq!(detached.len(), 2);
        assert_eq!(lines[0].text, "main Full");
    }

    #[test]
    fn edge_detach_keeps_a_three_letter_word_at_a_wide_gap() {
        // "The" has a three-character run: it is a word, never a
        // suspect, however wide its gap is.
        let img = detach_canvas();
        let line = line_with_words(vec![
            word("The", 10, 10, 20, 14),
            word("quick", 60, 10, 30, 14),
            word("brown", 94, 10, 34, 14),
        ]);
        let (lines, detached) = detach_edge_icon_words(&img, 1000, 60, vec![line]);
        assert!(detached.is_empty());
        assert_eq!(lines[0].text, "The quick brown");
    }

    #[test]
    fn edge_detach_needs_the_absolute_gap_too() {
        // The ratio term passes (gap 6 = 3x the base 2) but the
        // gap is under half the line height (6 < 10): kept.
        let img = detach_canvas();
        let line = line_with_words(vec![
            word("Q", 10, 10, 10, 20),
            word("ab", 26, 10, 14, 20),
            word("cd", 42, 10, 14, 20),
        ]);
        let (lines, detached) = detach_edge_icon_words(&img, 1000, 60, vec![line]);
        assert!(detached.is_empty());
        assert_eq!(lines[0].text, "Q ab cd");
    }

    #[test]
    fn edge_detach_keeps_an_overlapping_word() {
        // Words that overlap have a negative gap: no spacing
        // evidence exists, so nothing detaches. The "Q" is drawn
        // hollow (void >= 0.25) and a comparison gap exists, so
        // the verdict goes through the geometric branch — the
        // negative gap itself is what keeps the word, not a
        // missing void.
        let img = image(200, 40, |x, y| {
            let (cx, cy) = ((x as f64 - 16.5) / 5.5, (y as f64 - 16.5) / 5.5);
            let r = (cx * cx + cy * cy).sqrt();
            if (0.78..=1.02).contains(&r) {
                [200, 200, 200]
            } else {
                [25, 25, 28]
            }
        });
        let line = line_with_words(vec![
            word("Q", 10, 10, 14, 14),
            word("ab", 20, 10, 14, 14),
            word("cd", 36, 10, 14, 14),
        ]);
        let (lines, detached) = detach_edge_icon_words(&img, 200, 40, vec![line]);
        assert!(detached.is_empty());
        assert_eq!(lines[0].text, "Q ab cd");
    }

    #[test]
    fn edge_detach_measures_the_gap_from_the_outer_word() {
        // A word contained inside an earlier word's span ("in"
        // inside "Longword") must not inflate the next word's
        // gap: the trailing "Q" sits 5px from the outer word's
        // right edge, not 85px from the contained word's.
        let img = image(200, 40, |x, y| {
            let (cx, cy) = ((x as f64 - 121.5) / 5.5, (y as f64 - 16.5) / 5.5);
            let r = (cx * cx + cy * cy).sqrt();
            if (0.78..=1.02).contains(&r) {
                [200, 200, 200]
            } else {
                [25, 25, 28]
            }
        });
        let line = line_with_words(vec![
            word("Longword", 10, 10, 100, 14),
            word("in", 20, 12, 10, 10),
            word("Q", 115, 10, 14, 14),
        ]);
        let (lines, detached) = detach_edge_icon_words(&img, 200, 40, vec![line]);
        assert!(detached.is_empty());
        assert_eq!(lines[0].text, "Longword in Q");
    }

    // ---------- ink vote hardening ----------

    #[test]
    fn near_background_flat_fill_cannot_outvote_the_glyphs() {
        // A button-disc slice (77,73,66), 1500 solid px, shares the
        // block with ~700 px of cream glyph ink. Before the
        // hardening the fill won the vote, failed the contrast
        // floor, and the line fell back to pure white.
        let img = image(200, 80, |x, y| {
            let glyph = (10..80).contains(&x) && (20..50).contains(&y) && (x + y) % 3 == 0;
            let disc = (120..170).contains(&x) && (20..50).contains(&y);
            if glyph {
                [235, 219, 178]
            } else if disc {
                [77, 73, 66]
            } else {
                [56, 53, 51]
            }
        });
        let a = analyze_block(&img, 200, 80, &block_lh(10, 20, 160, 30, 30));
        assert_eq!(a.text_color, [235, 219, 178]);
    }

    #[test]
    fn bright_flat_fill_cannot_outvote_the_glyphs() {
        // Same shape with a high-contrast fill: the contrast
        // re-vote alone cannot save this (the fill passes the
        // floor); only the flat-component exclusion can.
        let img = image(200, 80, |x, y| {
            let glyph = (10..80).contains(&x) && (20..50).contains(&y) && (x + y) % 3 == 0;
            let disc = (120..170).contains(&x) && (20..50).contains(&y);
            if glyph {
                [235, 219, 178]
            } else if disc {
                [60, 120, 235]
            } else {
                [56, 53, 51]
            }
        });
        let a = analyze_block(&img, 200, 80, &block_lh(10, 20, 160, 30, 30));
        assert_eq!(a.text_color, [235, 219, 178]);
    }

    #[test]
    fn stray_bright_pixels_cannot_hijack_the_revote() {
        // The line's own glyphs sit below the contrast floor
        // (gray 80 on 56,53,51 ~ 1.5:1), so the first vote fails;
        // ten stray yellow pixels clear the floor on their own.
        // Without a support floor the re-vote would adopt yellow
        // for the whole line; with it, the readable fallback
        // (white on this dark background) stands.
        let img = image(200, 80, |x, y| {
            let glyph = (10..110).contains(&x) && (20..50).contains(&y) && (x + y) % 3 == 0;
            let stray = (150..152).contains(&x) && (20..25).contains(&y);
            if stray {
                [255, 255, 0]
            } else if glyph {
                [80, 80, 80]
            } else {
                [56, 53, 51]
            }
        });
        let a = analyze_block(&img, 200, 80, &block_lh(10, 20, 160, 30, 30));
        assert_eq!(a.text_color, [255, 255, 255]);
    }

    #[test]
    fn bold_connected_glyphs_keep_their_color() {
        // Thick-stroke glyphs (stroke ~ a fifth of the line
        // height), one of them a connected E-like component of
        // several hundred px: stroke ink is mostly boundary, so
        // the flat-fill exclusion must not touch it and the color
        // is adopted, not the fallback.
        let img = image(200, 90, |x, y| {
            let in_e = (20..60).contains(&x) && (20..70).contains(&y);
            let e_shape = in_e && (x < 30 || y < 30 || (42..52).contains(&y) || y >= 60);
            let bar = (80..90).contains(&x) && (20..70).contains(&y);
            let bar2 = (110..120).contains(&x) && (20..70).contains(&y);
            if e_shape || bar || bar2 {
                [235, 219, 178]
            } else {
                [40, 40, 40]
            }
        });
        // Line height 30: the E component (~1100 px) exceeds the
        // 30^2 area bound, so only its boundary share (~340 of
        // ~1100 px, well over a fifth) keeps it in the vote.
        let a = analyze_block(&img, 200, 90, &block_lh(20, 20, 100, 50, 30));
        assert_eq!(a.text_color, [235, 219, 178]);
    }

    // ---------- non-word ink clusters ----------

    fn cluster_probe(
        img: &[u8],
        w: i32,
        h: i32,
        block: &Block,
        words: &[crate::ocr::OcrWord],
        others: &[Block],
    ) -> (Vec<Block>, Vec<Block>) {
        let a = analyze_block(img, w, h, block);
        non_word_ink_clusters(
            img,
            w,
            h,
            block,
            &a.bg,
            block,
            bg_average(&a.bg),
            words,
            others,
        )
    }

    #[test]
    fn bell_between_words_becomes_a_preserved_strip() {
        // A solid icon in the wide gap between two words, with
        // >= 0.6 line heights of blank on both sides.
        let img = image(300, 60, |x, y| {
            if (105..121).contains(&x) && (22..38).contains(&y) {
                [235, 219, 178]
            } else {
                [40, 40, 40]
            }
        });
        let words = vec![word("main", 50, 20, 40, 20), word("Full", 140, 20, 36, 20)];
        let (strips, obstacles) =
            cluster_probe(&img, 300, 60, &block_lh(50, 20, 126, 20, 20), &words, &[]);
        assert_eq!(obstacles, Vec::new());
        assert_eq!(strips.len(), 1);
        assert_eq!(
            (strips[0].x, strips[0].y, strips[0].w, strips[0].h),
            (105, 22, 16, 16)
        );
    }

    #[test]
    fn lost_word_at_word_spacing_is_not_preserved() {
        // The same solid shape only 4 px from the word rectangle:
        // at word spacing this is indistinguishable from a word
        // the OCR lost, and lost words must be painted over, not
        // preserved next to their translation.
        let img = image(300, 60, |x, y| {
            if (94..110).contains(&x) && (22..38).contains(&y) {
                [235, 219, 178]
            } else {
                [40, 40, 40]
            }
        });
        let words = vec![word("main", 50, 20, 40, 20), word("Full", 140, 20, 36, 20)];
        let (strips, obstacles) =
            cluster_probe(&img, 300, 60, &block_lh(50, 20, 126, 20, 20), &words, &[]);
        assert!(strips.is_empty(), "strips: {strips:?}");
        assert!(obstacles.is_empty(), "obstacles: {obstacles:?}");
    }

    #[test]
    fn branch_icon_beside_the_block_becomes_an_obstacle() {
        let img = image(300, 60, |x, y| {
            if (110..128).contains(&x) && (21..39).contains(&y) {
                [235, 219, 178]
            } else {
                [40, 40, 40]
            }
        });
        let words = vec![word("main", 140, 20, 40, 20)];
        let (strips, obstacles) =
            cluster_probe(&img, 300, 60, &block_lh(140, 20, 100, 20, 20), &words, &[]);
        assert!(strips.is_empty());
        assert_eq!(obstacles.len(), 1);
        assert_eq!(
            (
                obstacles[0].x,
                obstacles[0].y,
                obstacles[0].w,
                obstacles[0].h
            ),
            (110, 21, 18, 18)
        );
    }

    #[test]
    fn button_disc_beside_the_block_becomes_an_obstacle() {
        // A flat disc slice in the block's row band, past its
        // right edge: solid ink far bigger than a glyph.
        let img = image(320, 80, |x, y| {
            if (190..240).contains(&x) && (15..55).contains(&y) {
                [77, 73, 66]
            } else {
                [56, 53, 51]
            }
        });
        let words = vec![word("High", 50, 20, 60, 30)];
        let (strips, obstacles) =
            cluster_probe(&img, 320, 80, &block_lh(50, 20, 100, 30, 30), &words, &[]);
        assert!(strips.is_empty());
        assert_eq!(obstacles.len(), 1);
        assert_eq!(
            (
                obstacles[0].x,
                obstacles[0].y,
                obstacles[0].w,
                obstacles[0].h
            ),
            (190, 20, 50, 30)
        );
    }

    #[test]
    fn multicolor_cluster_beside_the_block_becomes_an_obstacle() {
        // A gradient logo hugging the block (5 px away — far too
        // close for the separation test): only its multicolor ink
        // can qualify it, which is exactly why that test exists.
        let img = image(320, 80, |x, y| {
            if (75..95).contains(&x) && (20..50).contains(&y) {
                [
                    ((x * 8) % 256) as u8,
                    ((y * 8) % 256) as u8,
                    (((x + y) * 8) % 256) as u8,
                ]
            } else {
                [56, 53, 51]
            }
        });
        let words = vec![word("Test", 100, 20, 60, 30)];
        let (strips, obstacles) =
            cluster_probe(&img, 320, 80, &block_lh(100, 20, 80, 30, 30), &words, &[]);
        assert!(strips.is_empty());
        assert_eq!(obstacles.len(), 1);
        assert_eq!((obstacles[0].x, obstacles[0].w), (75, 20));
    }

    #[test]
    fn lost_trailing_word_is_not_an_obstacle() {
        // Ink a word-space past the block's edge — the shape the
        // cover extension exists to chase. It must stay chaseable:
        // no obstacle, so the extension can still cover it.
        let img = image(300, 60, |x, y| {
            if (156..186).contains(&x) && (22..38).contains(&y) && x % 4 < 2 {
                [235, 219, 178]
            } else {
                [40, 40, 40]
            }
        });
        let words = vec![word("text", 50, 20, 100, 20)];
        let (strips, obstacles) =
            cluster_probe(&img, 300, 60, &block_lh(50, 20, 100, 20, 20), &words, &[]);
        assert!(strips.is_empty());
        assert!(obstacles.is_empty(), "obstacles: {obstacles:?}");
    }

    #[test]
    fn ink_inside_another_block_is_not_registered() {
        // A solid shape inside a neighbouring block's rectangle
        // belongs to that block; it is not this block's obstacle.
        let img = image(400, 60, |x, y| {
            if (210..226).contains(&x) && (22..38).contains(&y) {
                [235, 219, 178]
            } else {
                [40, 40, 40]
            }
        });
        let words = vec![word("text", 50, 20, 100, 20)];
        let other = block_lh(200, 20, 80, 20, 20);
        let (strips, obstacles) = cluster_probe(
            &img,
            400,
            60,
            &block_lh(50, 20, 100, 20, 20),
            &words,
            &[other],
        );
        assert!(strips.is_empty());
        assert!(obstacles.is_empty(), "obstacles: {obstacles:?}");
    }

    #[test]
    fn logo_taller_than_the_line_still_becomes_an_obstacle() {
        // An app logo beside the text, rising above the line: its
        // top rows carry one of its three hue families (a red cap
        // over cyan over blue). Clipping the scan to the block's
        // rows cut the cap off entirely, the remaining ink read as
        // a two-sector arc, and the logo qualified as nothing —
        // the measured failure of the app logo beside
        // "4 Neon High". The scan margin keeps the whole mark in
        // view; the flow guard is untouched (this cluster is also
        // too far to chain, but multicolor never needed it).
        let img = image(320, 80, |x, y| {
            if (60..84).contains(&x) && (14..44).contains(&y) {
                if y < 19 {
                    [220, 60, 50]
                } else if y < 30 {
                    [40, 200, 210]
                } else {
                    [60, 90, 230]
                }
            } else {
                [40, 40, 40]
            }
        });
        let words = vec![word("High", 100, 20, 60, 20)];
        let (strips, obstacles) =
            cluster_probe(&img, 320, 80, &block_lh(100, 20, 100, 20, 20), &words, &[]);
        assert!(strips.is_empty());
        assert_eq!(obstacles.len(), 1);
        // The obstacle keeps the in-rows geometry; only the hue
        // evidence came from the rows above and below.
        assert_eq!(
            (
                obstacles[0].x,
                obstacles[0].y,
                obstacles[0].w,
                obstacles[0].h
            ),
            (60, 20, 24, 20)
        );
    }

    #[test]
    fn margin_icon_above_the_rows_is_not_a_strip() {
        // A solid icon inside the block's x-span and inside the
        // hue-extension margin, but sharing none of the block's
        // rows: it belongs to the row above. Margin ink on its own
        // creates nothing — it only extends the hue evidence of a
        // cluster it touches — so this block neither preserves it
        // nor takes it as an obstacle.
        let img = image(300, 60, |x, y| {
            if (105..121).contains(&x) && (8..18).contains(&y) {
                [235, 219, 178]
            } else {
                [40, 40, 40]
            }
        });
        let words = vec![word("main", 50, 20, 40, 20), word("Full", 140, 20, 36, 20)];
        let (strips, obstacles) =
            cluster_probe(&img, 300, 60, &block_lh(50, 20, 126, 20, 20), &words, &[]);
        assert!(strips.is_empty(), "strips: {strips:?}");
        assert!(obstacles.is_empty(), "obstacles: {obstacles:?}");
    }

    // ---------- sideways limits (the shared extension wiring) ----------

    #[test]
    fn dropped_icon_word_bounds_the_extension_like_a_skipped_block() {
        // The shipped drift: the verification probe folded dropped
        // icon words into the extension limits and production did
        // not, so the logo the probe proved protected was painted
        // over on the real screen. The folding lives in this one
        // function now; pin the dropped-word part of it.
        let block = block_lh(914, 482, 165, 28, 28);
        let dropped = vec![word("A", 869, 479, 32, 30), word("'t", 1208, 483, 20, 22)];
        let (left, right) = sideways_limits(&block, &[], 0, &dropped, &[]);
        assert_eq!(left, Some(901));
        assert_eq!(right, Some(1208));
    }

    #[test]
    fn sideways_limits_take_the_nearest_neighbour_on_each_side() {
        let block = block_lh(200, 100, 100, 20, 20);
        let others = vec![
            block_lh(50, 100, 100, 20, 20),
            block_lh(120, 100, 60, 20, 20),
            block_lh(400, 100, 50, 20, 20),
            block_lh(350, 100, 40, 20, 20),
            block_lh(120, 200, 60, 20, 20),
            block.clone(),
        ];
        let (left, right) = sideways_limits(&block, &others, 5, &[], &[]);
        assert_eq!(left, Some(180));
        assert_eq!(right, Some(350));
        // An obstacle nearer than any block beats the block bound.
        let obstacles = vec![block_lh(310, 100, 20, 20, 20)];
        let (_, right) = sideways_limits(&block, &others, 5, &[], &obstacles);
        assert_eq!(right, Some(310));
        // A dropped word outside the row band bounds nothing.
        let dropped = vec![word("A", 320, 300, 20, 20)];
        let (_, right) = sideways_limits(&block, &others, 5, &dropped, &[]);
        assert_eq!(right, Some(350));
    }

    #[test]
    fn production_wiring_uses_the_shared_stages() {
        // Drift guard for the two wirings that once diverged
        // between the verification probe and production: if
        // main.rs ever stops delegating them to the shared
        // functions — or delegates with the wrong inputs, e.g.
        // an empty dropped set instead of the real one — this
        // test fails before the behaviour can silently split
        // again. (A plain name check would not catch the wrong
        // inputs; the call's argument list is part of the wiring.)
        let main = include_str!("main.rs");
        let call = main
            .find("appearance::sideways_limits(")
            .expect("main.rs must call appearance::sideways_limits");
        let mut end = (call + 300).min(main.len());
        while !main.is_char_boundary(end) {
            end -= 1;
        }
        let args = &main[call..end];
        assert!(
            args.contains("&all_blocks"),
            "limits from all_blocks: {args}"
        );
        assert!(
            args.contains("&dropped_icon_words"),
            "limits must fold the dropped icon words: {args}"
        );
        assert!(args.contains("&obstacles"), "limits from obstacles: {args}");
        assert!(main.contains("appearance::split_blocks_at_icon_gaps("));
        // The edge detachment is part of the same wiring: it must
        // run on the intake lines and its output must join the
        // dropped set that bounds the cover growth.
        let detach_at = main
            .find("appearance::detach_edge_icon_words(")
            .expect("main.rs must call appearance::detach_edge_icon_words");
        let mut dend = (detach_at + 200).min(main.len());
        while !main.is_char_boundary(dend) {
            dend -= 1;
        }
        let dargs = &main[detach_at..dend];
        assert!(
            dargs.contains("lines"),
            "detachment runs on the intake lines: {dargs}"
        );
        assert!(
            main.contains("dropped_icon_words.extend(detached_icon_words)"),
            "detached words must join the obstacle set"
        );
    }

    #[test]
    fn edge_logo_hue_extension_stays_in_bounds() {
        // A multicolor mark flush with the image's left edge,
        // taller than the line, most of its red cap above the
        // scan rows (in-scan the cap is 5% of the saturated ink,
        // below the 8% significance floor, so only the margin
        // extension can qualify the mark). The flood reaches
        // y = 0 at x = 0: an unclamped flood window read x = -1
        // there and panicked on the negative pixel index.
        let img = image(320, 60, |x, y| {
            if x < 24 && y < 30 {
                if y < 4 {
                    [220, 60, 50]
                } else if y < 17 {
                    [40, 200, 210]
                } else {
                    [60, 90, 230]
                }
            } else {
                [40, 40, 40]
            }
        });
        let words = vec![word("High", 40, 3, 60, 20)];
        let (strips, obstacles) =
            cluster_probe(&img, 320, 60, &block_lh(40, 3, 100, 20, 20), &words, &[]);
        assert!(strips.is_empty());
        assert_eq!(obstacles.len(), 1);
        assert_eq!(
            (
                obstacles[0].x,
                obstacles[0].y,
                obstacles[0].w,
                obstacles[0].h
            ),
            (0, 3, 24, 20)
        );
    }

    // ---------- icon-gap block split ----------

    #[test]
    fn block_splits_at_a_bell_in_a_clean_word_gap() {
        // "main [bell] Full access": the bell is a strip in a
        // clean gap, so the block becomes the two items it
        // actually is, and the bell is inside neither cover.
        let img = image(300, 60, |x, y| {
            if (105..121).contains(&x) && (22..38).contains(&y) {
                [235, 219, 178]
            } else {
                [40, 40, 40]
            }
        });
        let words = vec![
            word("main", 50, 20, 40, 20),
            word("Full", 140, 20, 36, 20),
            word("access", 182, 20, 50, 20),
        ];
        let line = line_with_words(words);
        let block = Block {
            x: 50,
            y: 20,
            w: 182,
            h: 20,
            text: "main Full access".to_string(),
            line_height: 20,
        };
        let out = split_blocks_at_icon_gaps(&img, 300, 60, &[line], vec![block]);
        assert_eq!(out.len(), 2);
        assert_eq!((out[0].x, out[0].w, out[0].text.as_str()), (50, 40, "main"));
        assert_eq!(
            (out[1].x, out[1].w, out[1].text.as_str()),
            (140, 92, "Full access")
        );
    }

    #[test]
    fn block_does_not_split_when_a_word_straddles_the_strip() {
        // A tall multicolor icon (a strip despite the word on it)
        // with a small word sitting inside its span: the strip's
        // zone crosses the word's rectangle, so the gap is not
        // clean and the block keeps the preserve-strip behaviour.
        let img = image(300, 60, |x, y| {
            if (100..130).contains(&x) && (18..42).contains(&y) {
                if y < 26 {
                    [220, 60, 50]
                } else if y < 34 {
                    [40, 200, 210]
                } else {
                    [60, 90, 230]
                }
            } else {
                [40, 40, 40]
            }
        });
        let words = vec![
            word("main", 40, 20, 40, 20),
            word("x", 108, 24, 20, 10),
            word("Full", 150, 20, 36, 20),
        ];
        let line = line_with_words(words);
        let block = Block {
            x: 40,
            y: 20,
            w: 146,
            h: 20,
            text: "main x Full".to_string(),
            line_height: 20,
        };
        let out = split_blocks_at_icon_gaps(&img, 300, 60, &[line], vec![block.clone()]);
        assert_eq!(out, vec![block]);
    }

    #[test]
    fn multi_line_block_never_splits_at_a_strip() {
        // The bell geometry of the split test, but the block is a
        // two-line paragraph: a horizontal cut would slice the
        // second line, so the block passes through whole.
        let img = image(300, 100, |x, y| {
            if (105..121).contains(&x) && (22..38).contains(&y) {
                [235, 219, 178]
            } else {
                [40, 40, 40]
            }
        });
        let words1 = vec![
            word("main", 50, 20, 40, 20),
            word("Full", 140, 20, 36, 20),
            word("access", 182, 20, 50, 20),
        ];
        let line1 = line_with_words(words1);
        let words2 = vec![
            word("second", 50, 48, 60, 20),
            word("line", 116, 48, 40, 20),
        ];
        let line2 = line_with_words(words2);
        let block = Block {
            x: 50,
            y: 20,
            w: 182,
            h: 48,
            text: "main Full access second line".to_string(),
            line_height: 20,
        };
        let out = split_blocks_at_icon_gaps(&img, 300, 100, &[line1, line2], vec![block.clone()]);
        assert_eq!(out, vec![block]);
    }

    #[test]
    fn strip_with_words_on_one_side_only_does_not_split() {
        // An icon inside the span but past the last word (the
        // line rectangle is wider than its words): no second item
        // exists, so nothing splits and the strip stays a strip.
        let img = image(300, 60, |x, y| {
            if (190..206).contains(&x) && (22..38).contains(&y) {
                [235, 219, 178]
            } else {
                [40, 40, 40]
            }
        });
        let words = vec![word("main", 50, 20, 40, 20), word("Full", 140, 20, 36, 20)];
        let mut line = line_with_words(words);
        line.w = 200;
        let block = Block {
            x: 50,
            y: 20,
            w: 200,
            h: 20,
            text: "main Full".to_string(),
            line_height: 20,
        };
        let out = split_blocks_at_icon_gaps(&img, 300, 60, &[line], vec![block.clone()]);
        assert_eq!(out, vec![block]);
    }
}
