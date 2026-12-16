//! Layout depends on the player's position, never on arrival time or UI ticks.
use crate::comments::Comment;

const FLIGHT_MS: u64 = 4000;
const LANES: usize = 12;
const MIN_GAP_MS: u64 = 250;
// Bound work for a single draw even when thousands of unusually long rows
// all fall between two ticks. Excess comments may be skipped, never delayed.
const MAX_LAYOUTS: usize = LANES * (FLIGHT_MS / MIN_GAP_MS) as usize;

fn gap_ms(width: f32, length: f32) -> f32 {
    (length + 12.0) / (width + length) * FLIGHT_MS as f32
}

pub struct Line<T> {
    pub layout: T,
    pub lane: usize,
    start: u64,
    width: f32,
}

impl<T> Line<T> {
    pub fn left(&self, now: u64, width: f32) -> f32 {
        let progress = now.saturating_sub(self.start) as f32 / FLIGHT_MS as f32;
        width - progress * (width + self.width)
    }
}

pub struct Timeline<T> {
    comments: Vec<Comment>,
    next: usize,
    last: u64,
    viewport: (f32, f32),
    pub visible: Vec<Line<T>>,
}

impl<T> Timeline<T> {
    pub fn new(comments: Vec<Comment>) -> Self {
        Self {
            comments,
            next: 0,
            last: 0,
            viewport: (0.0, 0.0),
            visible: Vec::new(),
        }
    }

    pub fn row_height(height: f32) -> f32 {
        (height / LANES as f32).max(26.0)
    }

    pub fn advance(
        &mut self,
        now: u64,
        width: f32,
        height: f32,
        mut prepare: impl FnMut(&str) -> Option<(T, f32)>,
    ) {
        if now < self.last || self.viewport != (width, height) {
            self.visible.clear();
            self.next = 0;
        }
        self.last = now;
        self.viewport = (width, height);
        let expired = |start: u64| now.saturating_sub(start) >= FLIGHT_MS;
        self.visible.retain(|line| !expired(line.start));
        self.next = self
            .next
            .max(self.comments.partition_point(|row| expired(row.time_ms)));
        let end = self.comments.partition_point(|row| row.time_ms <= now);
        let count = ((height / Self::row_height(height)) as usize).clamp(1, LANES);
        let mut occupied = [None; LANES];
        for line in &self.visible {
            occupied[line.lane] = Some((line.start, line.width));
        }
        let mut layouts = 0;
        for row in &self.comments[self.next..end] {
            if layouts == MAX_LAYOUTS {
                break;
            }
            if occupied[..count]
                .iter()
                .all(|slot| slot.is_some_and(|(start, _)| row.time_ms - start < MIN_GAP_MS))
            {
                continue;
            }
            // These rows used to consume a layout even when the previous line
            // alone ruled out every lane. Keep charging the same per-draw budget.
            layouts += 1;
            if occupied[..count].iter().all(|slot| {
                slot.is_some_and(|(start, previous)| {
                    let elapsed = row.time_ms - start;
                    // Longer text can only increase the required gap. Leave a
                    // millisecond at the boundary for f32 rounding. For widths
                    // <= 12 even the minimum gap spans the entire flight.
                    elapsed < MIN_GAP_MS || elapsed as f32 + 1.0 < gap_ms(width, previous)
                })
            }) {
                continue;
            }
            let Some((layout, length)) = prepare(&row.text) else {
                continue;
            };
            let can_fit = |slot: &Option<(u64, f32)>| {
                let Some((start, previous)) = *slot else {
                    return true;
                };
                // A gap is needed both when this line enters and when its
                // predecessor exits. The longer line sets the tighter bound.
                let longest = previous.max(length);
                let elapsed = row.time_ms - start;
                elapsed >= MIN_GAP_MS && elapsed as f32 >= gap_ms(width, longest)
            };
            if let Some(lane) = (0..count)
                .filter(|&i| can_fit(&occupied[i]))
                .min_by_key(|&i| occupied[i].map(|(start, _)| start))
            {
                occupied[lane] = Some((row.time_ms, length));
                self.visible.push(Line {
                    layout,
                    start: row.time_ms,
                    width: length,
                    lane,
                });
            }
        }
        self.next = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(times: &[u64]) -> Timeline<String> {
        Timeline::new(
            times
                .iter()
                .map(|&time_ms| Comment {
                    time_ms,
                    text: time_ms.to_string(),
                })
                .collect(),
        )
    }

    fn measure(s: &str) -> Option<(String, f32)> {
        Some((s.to_owned(), 100.0))
    }

    #[test]
    fn late_arrival_pause_resume_and_replay_use_media_time() {
        let mut track = rows(&[0, 3500, 7500]);
        track.advance(5500, 900.0, 500.0, measure);
        assert_eq!(track.visible.len(), 1);
        assert_eq!(track.visible[0].layout, "3500");
        assert_eq!(track.visible[0].left(5500, 900.0), 400.0);
        track.advance(5500, 900.0, 500.0, |_| {
            panic!("paused text should be reused")
        });
        assert_eq!(track.visible[0].left(5500, 900.0), 400.0);
        track.advance(6500, 900.0, 500.0, measure);
        assert_eq!(track.visible[0].left(6500, 900.0), 150.0);
        track.advance(7500, 900.0, 500.0, measure);
        assert_eq!(track.visible.len(), 1);
        assert_eq!(track.visible[0].layout, "7500");
        track.advance(250, 900.0, 500.0, measure);
        assert_eq!(track.visible[0].layout, "0");
    }

    #[test]
    fn longer_text_cannot_overtake_a_short_line() {
        let mut track = rows(&[0, 1000, 2100]);
        track.advance(2200, 900.0, 26.0, |s| {
            Some((s.to_owned(), if s == "0" { 80.0 } else { 900.0 }))
        });
        assert_eq!(track.visible.len(), 2);
        assert_eq!(track.visible[1].layout, "2100");
        for ms in [2100, 3000, 3999] {
            assert!(track.visible[0].left(ms, 900.0) + 80.0 < track.visible[1].left(ms, 900.0));
        }
    }

    #[test]
    fn blocked_rows_skip_shaping_but_still_count_towards_the_draw_limit() {
        let mut times = vec![0];
        times.extend([250; MAX_LAYOUTS - 1]);
        times.extend([3000, 3501]);
        let mut track = rows(&times);
        track.advance(3500, 900.0, 26.0, |text| {
            assert_eq!(text, "0");
            Some((text.to_owned(), 900.0))
        });
        assert_eq!(track.visible.len(), 1);
        track.advance(3501, 900.0, 26.0, measure);
        assert_eq!(track.visible[1].layout, "3501");
    }

    #[test]
    fn previous_width_does_not_hide_an_eligible_neighboring_lane() {
        let mut track = rows(&[0, 1, 250, 251]);
        track.advance(251, 900.0, 52.0, |text| {
            assert_ne!(text, "250");
            Some((text.to_owned(), if text == "0" { 900.0 } else { 40.0 }))
        });
        assert_eq!(track.visible.len(), 3);
        assert_eq!(track.visible[2].lane, 1);
        assert_eq!(track.visible[2].layout, "251");
    }

    #[test]
    fn excessive_candidates_do_not_stall_or_reappear_after_their_time() {
        let mut track = rows(&[0; 12000]);
        let mut attempts = 0;
        track.advance(100, 800.0, 480.0, |_| {
            attempts += 1;
            None
        });
        assert_eq!(attempts, MAX_LAYOUTS);
        track.advance(110, 800.0, 480.0, |_| {
            panic!("must not replay skipped rows")
        });
    }

    #[test]
    fn dense_burst_uses_distinct_lanes_and_limits_layouts() {
        let mut track = rows(&[1; 12000]);
        let mut shaped = 0;
        track.advance(500, 800.0, 480.0, |s| {
            shaped += 1;
            measure(s)
        });
        assert_eq!(shaped, LANES);
        for (lane, line) in track.visible.iter().enumerate() {
            assert_eq!(line.lane, lane);
        }
        track.advance(500, 400.0, 78.0, measure);
        assert_eq!(track.visible.len(), 3);
        track.advance(4001, 400.0, 78.0, measure);
        assert!(track.visible.is_empty());
    }
}
