//! Movement read from pictures of a running program, taken while scripted input plays it (ROADMAP
//! R2.5): how fast something moves, how high it rises, how often the picture flashes. What moved
//! is found as the centre of the pixels that changed between two pictures, so it reads one thing
//! moving over a still background; a view that scrolls with the player changes most of the
//! picture and is left out rather than read as movement.

use crate::tools::web_common::Image;

/// A channel must move by more than this (out of 255) for a pixel to count as changed, so
/// dithering and compression noise don't.
const NOISE: u8 = 24;
/// A change over this share of the picture is the whole view moving, not one thing.
const WHOLE_VIEW: f64 = 0.25;
/// Estimates of where a rising thing started that differ by more than this many pixels don't
/// describe one thing moving.
const SAME_START: f64 = 1.0;
/// A change under this share of the picture is quiet (nothing happened between two pictures).
const QUIET: f64 = 0.0005;

/// How two pictures of the same size differ.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Change {
    /// The share of pixels that changed, 0..=1.
    pub fraction: f64,
    /// The centre of the changed pixels, in pixels from the top left; `None` when none changed.
    pub centre: Option<(f64, f64)>,
}

/// How `b` differs from `a`; `None` when they aren't the same size.
pub fn change(a: &Image, b: &Image) -> Option<Change> {
    if a.width != b.width || a.height != b.height || a.rgba.len() != b.rgba.len() || a.width == 0 {
        return None;
    }
    let width = a.width as usize;
    let (mut n, mut sx, mut sy) = (0u64, 0f64, 0f64);
    for (i, (p, q)) in a.rgba.as_chunks::<4>().0.iter().zip(b.rgba.as_chunks::<4>().0).enumerate() {
        if p[..3].iter().zip(&q[..3]).any(|(x, y)| x.abs_diff(*y) > NOISE) {
            n += 1;
            sx += (i % width) as f64;
            sy += (i / width) as f64;
        }
    }
    let total = (u64::from(a.width) * u64::from(a.height)).max(1) as f64;
    Some(Change { fraction: n as f64 / total, centre: (n > 0).then(|| (sx / n as f64, sy / n as f64)) })
}

/// A picture and when it was taken, in milliseconds from the start of the input.
pub struct Frame {
    pub at_ms: u64,
    pub image: Image,
}

/// The centre of what changed from `a` to `b`, when one thing moved.
fn moved(a: &Image, b: &Image) -> Option<(f64, f64)> {
    let c = change(a, b)?;
    c.centre.filter(|_| c.fraction >= QUIET && c.fraction <= WHOLE_VIEW)
}

/// Where the moving thing was, between each two pictures: (seconds, x, y).
fn track(frames: &[Frame]) -> Vec<(f64, f64, f64)> {
    frames
        .windows(2)
        .filter_map(|pair| {
            let [a, b] = pair else { return None };
            let (x, y) = moved(&a.image, &b.image)?;
            Some(((a.at_ms + b.at_ms) as f64 / 2000.0, x, y))
        })
        .collect()
}

/// Along which way a speed is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    Across,
    Down,
}

/// How fast the moving thing went along `axis`, in pixels a second (a least-squares line through
/// where it was). `None` without at least three places spanning a third of a second.
pub fn speed(frames: &[Frame], axis: Axis) -> Option<f64> {
    let points: Vec<(f64, f64)> = track(frames).into_iter().map(|(t, x, y)| (t, if axis == Axis::Across { x } else { y })).collect();
    let (first, last) = (points.first()?.0, points.last()?.0);
    if points.len() < 3 || last - first < 0.3 {
        return None;
    }
    let n = points.len() as f64;
    let (mt, mv) = (points.iter().map(|p| p.0).sum::<f64>() / n, points.iter().map(|p| p.1).sum::<f64>() / n);
    let var = points.iter().map(|(t, _)| (t - mt).powi(2)).sum::<f64>();
    (var > 0.0).then(|| (points.iter().map(|(t, v)| (t - mt) * (v - mv)).sum::<f64>() / var).abs())
}

/// How far the moving thing rose above where it stood in the first picture, in pixels. `None`
/// without at least three places.
///
/// Against the first picture, what changed is the thing where it started and where it is now,
/// so the centre of the change lies halfway between the two. Two such centres and the centre of
/// the change between their own pictures give where it started.
pub fn rise(frames: &[Frame]) -> Option<f64> {
    let (still, rest) = frames.split_first()?;
    let from_still: Vec<Option<f64>> = rest.iter().map(|f| moved(&still.image, &f.image).map(|c| c.1)).collect();
    let mut starts: Vec<f64> = rest
        .windows(2)
        .zip(from_still.windows(2))
        .filter_map(|(pair, c)| {
            let ([a, b], [Some(ca), Some(cb)]) = (pair, c) else { return None };
            Some(ca + cb - moved(&a.image, &b.image)?.1)
        })
        .collect();
    if from_still.iter().flatten().count() < 3 || starts.is_empty() {
        return None;
    }
    starts.sort_by(f64::total_cmp);
    let start = starts[starts.len() / 2];
    // The halfway rule holds for a thing that moves clear of where it was, or overlaps it evenly;
    // a lopsided shape overlapping itself breaks it, and its estimates of the start disagree.
    let spread = starts.last()? - starts.first()?;
    if spread > SAME_START {
        return None;
    }
    Some(from_still.iter().flatten().map(|c| 2.0 * (start - c)).fold(0.0, f64::max))
}

/// How often the picture changes after being still, a second: shots fired, flashes, blinks.
/// `None` over less than half a second.
///
/// A change is counted when the picture starts changing after a still pair, and when it leaves
/// the first picture's look after matching it; the larger count is the rate. The second reads a
/// flash shown every other picture, where no pair is ever still.
pub fn rate(frames: &[Frame]) -> Option<f64> {
    let first = frames.first()?;
    let secs = (frames.last()?.at_ms.saturating_sub(first.at_ms)) as f64 / 1000.0;
    if secs < 0.5 {
        return None;
    }
    // Pictures that can't be compared (the window changed size) leave the rate unknown.
    let active = |a: &Image, b: &Image| change(a, b).map(|c| c.fraction >= QUIET);
    let onsets = |on: &[bool]| on.windows(2).filter(|w| !w[0] && w[1]).count() + usize::from(on.first() == Some(&true));
    let between: Vec<bool> = frames.windows(2).map(|p| active(&p[0].image, &p[1].image)).collect::<Option<_>>()?;
    let away: Vec<bool> = frames.iter().map(|f| active(&first.image, &f.image)).collect::<Option<_>>()?;
    Some(onsets(&between).max(onsets(&away)) as f64 / secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: u32 = 160;
    const H: u32 = 120;

    /// A dark picture with a light 8×8 square at (x, y).
    fn square(x: u32, y: u32) -> Image {
        let mut rgba = vec![20u8; (W * H * 4) as usize];
        for row in y..(y + 8).min(H) {
            for col in x..(x + 8).min(W) {
                let i = ((row * W + col) * 4) as usize;
                rgba[i..i + 3].copy_from_slice(&[230, 230, 230]);
            }
        }
        Image { width: W, height: H, rgba }
    }

    #[test]
    fn a_square_moving_right_is_read_at_its_speed() {
        // 6 px every 100 ms: 60 px/s.
        let frames: Vec<Frame> = (0..10).map(|i| Frame { at_ms: i * 100, image: square(10 + 6 * i as u32, 50) }).collect();
        let across = speed(&frames, Axis::Across).unwrap();
        assert!((across - 60.0).abs() < 3.0, "{across}");
        assert!(speed(&frames, Axis::Down).unwrap() < 3.0, "it didn't move down");
        let slower: Vec<Frame> = (0..10).map(|i| Frame { at_ms: i * 100, image: square(10 + 3 * i as u32, 50) }).collect();
        assert!(speed(&slower, Axis::Across).unwrap() < across, "half the steps read slower");
    }

    #[test]
    fn a_jump_is_read_as_its_height_and_a_scrolling_view_is_not_movement() {
        let ys = [90, 80, 70, 62, 58, 56, 58, 62, 70, 80, 90];
        let frames: Vec<Frame> = ys.iter().enumerate().map(|(i, y)| Frame { at_ms: i as u64 * 50, image: square(70, *y) }).collect();
        let height = rise(&frames).unwrap();
        assert!(height > 25.0 && height < 40.0, "it rose about 34 px: {height}");
        // A quick jump, where one picture's step is as large as the square.
        let quick: Vec<Frame> = [90, 60, 50, 60, 90].iter().enumerate().map(|(i, y)| Frame { at_ms: i as u64 * 100, image: square(70, *y) }).collect();
        let height = rise(&quick).unwrap();
        assert!((height - 40.0).abs() < 4.0, "it rose 40 px from where it stood: {height}");
        // A lopsided shape (a bar on a thin stem) that overlaps itself: read close to its 3 px, or
        // not at all.
        let tee = |y: u32| {
            let mut img = square(200, 200);
            for col in 70..78 {
                let i = ((y * W + col) * 4) as usize;
                img.rgba[i..i + 3].copy_from_slice(&[230, 230, 230]);
            }
            for row in y + 1..y + 16 {
                let i = ((row * W + 73) * 4) as usize;
                img.rgba[i..i + 3].copy_from_slice(&[230, 230, 230]);
            }
            img
        };
        let lopsided: Vec<Frame> = [90, 89, 88, 87, 88, 89, 90].iter().enumerate().map(|(i, y)| Frame { at_ms: i as u64 * 100, image: tee(*y) }).collect();
        let read = rise(&lopsided);
        assert!(read.is_none_or(|h| (h - 3.0).abs() <= 0.75), "a lopsided shape isn't misread: {read:?}");
        let scrolled: Vec<Frame> =
            (0..6u8).map(|i| Frame { at_ms: u64::from(i) * 100, image: Image { width: W, height: H, rgba: vec![i * 40; (W * H * 4) as usize] } }).collect();
        assert_eq!(speed(&scrolled, Axis::Across), None, "the whole picture changing isn't one thing moving");
    }

    #[test]
    fn flashes_are_counted_a_second() {
        // A flash every 4th picture at 100 ms: 2.5 a second.
        let frames: Vec<Frame> = (0..21).map(|i| Frame { at_ms: i * 100, image: if i % 4 == 1 { square(30, 30) } else { square(200, 200) } }).collect();
        let r = rate(&frames).unwrap();
        assert!((r - 2.5).abs() < 0.3, "{r}");
        // Shown every other picture: no two pictures in a row are the same.
        let every_other: Vec<Frame> = (0..21).map(|i| Frame { at_ms: i * 100, image: if i % 2 == 1 { square(30, 30) } else { square(200, 200) } }).collect();
        let fast = rate(&every_other).unwrap();
        assert!((fast - 5.0).abs() < 0.5, "{fast}");
        assert_eq!(rate(&frames[..3]), None, "too short to say");
        let mut resized: Vec<Frame> = (0..6).map(|i| Frame { at_ms: i * 100, image: square(30, 30) }).collect();
        resized[3].image = Image { width: 1, height: 1, rgba: vec![0; 4] };
        assert_eq!(rate(&resized), None, "pictures of different sizes leave the rate unknown");
        assert_eq!(change(&square(0, 0), &Image { width: 1, height: 1, rgba: vec![0; 4] }), None, "different sizes don't compare");
    }
}
