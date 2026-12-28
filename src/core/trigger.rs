use std::time::{Duration, Instant};

use regex::{Regex, RegexBuilder};

use crate::core::config::{AutoTrigger, TriggerAction};
use crate::core::serial::{LineEnding, format_hex_bytes, parse_hex_bytes};

/// Bounded rolling single-line buffer cap (prevents unbounded memory on newline-free binary streams).
const MAX_TRIGGER_LINE_BYTES: usize = 2048;

/// Cap on simultaneously queued delayed auto-replies so memory stays strictly bounded.
const MAX_PENDING_REPLIES: usize = 32;

/// Notification emitted to the UI whenever an [`AutoTrigger`] fires on the serial worker thread.
#[derive(Debug, Clone)]
pub struct TriggerHitEvent {
    pub trigger_id: String,
    pub trigger_name: String,
    pub action: TriggerAction,
    pub matched_line: String,
    pub disarmed_one_shot: bool,
}

/// Outbound auto-reply scheduled for non-blocking transmission when `due_at` is reached.
#[derive(Debug, Clone)]
pub struct PendingTriggerReply {
    pub due_at: Instant,
    pub payload: Vec<u8>,
    pub echo_line: String,
}

enum TriggerMatcher {
    Exact(String),
    Regex(Regex),
}

impl TriggerMatcher {
    fn compile(pattern: &str, use_regex: bool, case_sensitive: bool) -> Option<Self> {
        if pattern.is_empty() {
            return None;
        }
        if use_regex {
            let re = RegexBuilder::new(pattern)
                .case_insensitive(!case_sensitive)
                .build()
                .ok()?;
            Some(Self::Regex(re))
        } else if case_sensitive {
            Some(Self::Exact(pattern.to_owned()))
        } else {
            // Compile case-insensitive literal via escaped Regex DFA to avoid allocating a
            // lowercased `String` per incoming UART line/chunk on the serial I/O hot path.
            let escaped = regex::escape(pattern);
            let re = RegexBuilder::new(&escaped)
                .case_insensitive(true)
                .build()
                .ok()?;
            Some(Self::Regex(re))
        }
    }

    fn is_match(&self, line: &str) -> bool {
        match self {
            Self::Exact(needle) => line.contains(needle.as_str()),
            Self::Regex(re) => re.is_match(line),
        }
    }
}

struct CompiledTrigger {
    id: String,
    name: String,
    matcher: TriggerMatcher,
    action: TriggerAction,
    reply_bytes: Option<Vec<u8>>,
    reply_echo: Option<String>,
    delay: Duration,
    cooldown: Duration,
    one_shot: bool,
    disarmed: bool,
    last_fired_at: Option<Instant>,
    fired_on_current_line: bool,
}

impl CompiledTrigger {
    fn from_rule(rule: &AutoTrigger) -> Option<Self> {
        if !rule.enabled || rule.pattern.trim().is_empty() {
            return None;
        }
        let matcher = TriggerMatcher::compile(&rule.pattern, rule.use_regex, rule.case_sensitive)?;
        let (reply_bytes, reply_echo) = if rule.action == TriggerAction::Reply {
            let encoded = encode_trigger_reply(
                &rule.reply_payload,
                rule.reply_hex,
                rule.reply_line_ending.into(),
            )?;
            let echo = if rule.reply_hex {
                format!(
                    "[TRIG: {}] >> HEX {}",
                    rule.display_name(),
                    format_hex_bytes(&encoded)
                )
            } else {
                let preview = rule.reply_payload.replace(['\r', '\n'], " ");
                let eol: LineEnding = rule.reply_line_ending.into();
                format!("[TRIG: {}] >> {preview} ({})", rule.display_name(), eol.label())
            };
            (Some(encoded), Some(echo))
        } else {
            (None, None)
        };

        Some(Self {
            id: rule.id.clone(),
            name: rule.display_name().to_owned(),
            matcher,
            action: rule.action,
            reply_bytes,
            reply_echo,
            delay: Duration::from_millis(u64::from(rule.delay_ms)),
            cooldown: Duration::from_millis(u64::from(rule.cooldown_ms)),
            one_shot: rule.one_shot,
            disarmed: false,
            last_fired_at: None,
            fired_on_current_line: false,
        })
    }
}

/// Maximum bytes skipped inside an unterminated OSC sequence before recovering to normal text.
const MAX_TRIGGER_OSC_BYTES: usize = 256;

/// Real-time expect / auto-reply / alert matcher running strictly on the dedicated serial I/O
/// OS thread with bounded rolling memory (`<= 2 KiB`) and non-blocking delayed replies.
#[derive(Default)]
pub struct TriggerEngine {
    rules: Vec<CompiledTrigger>,
    pending_replies: Vec<PendingTriggerReply>,
    line_buf: String,
    ansi_state: AnsiStripState,
    osc_len: usize,
    utf8_carry: [u8; 4],
    utf8_carry_len: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum AnsiStripState {
    #[default]
    Normal,
    Esc,
    Csi,
    Osc,
    OscEsc,
}

impl TriggerEngine {
    pub fn new(rules: &[AutoTrigger]) -> Self {
        let mut engine = Self::default();
        engine.update_rules(rules);
        engine
    }

    /// Replace active compiled trigger rules while preserving one-shot disarm state for
    /// unchanged rules in the current session.
    pub fn update_rules(&mut self, rules: &[AutoTrigger]) {
        self.update_rules_with_rearm(rules, false, &[]);
    }

    /// Replace active compiled trigger rules while optionally re-arming all one-shot rules
    /// (`rearm_all = true`) or a specific subset (`rearm_ids`) atomically without clearing
    /// unrelated disarmed one-shots.
    pub fn update_rules_with_rearm(
        &mut self,
        rules: &[AutoTrigger],
        rearm_all: bool,
        rearm_ids: &[String],
    ) {
        let prev_disarmed: Vec<String> = if rearm_all {
            Vec::new()
        } else {
            self.rules
                .iter()
                .filter(|r| r.disarmed && !rearm_ids.iter().any(|id| id == &r.id))
                .map(|r| r.id.clone())
                .collect()
        };
        self.rules = rules
            .iter()
            .filter_map(|rule| {
                let mut compiled = CompiledTrigger::from_rule(rule)?;
                if compiled.one_shot && prev_disarmed.iter().any(|id| id == &compiled.id) {
                    compiled.disarmed = true;
                }
                Some(compiled)
            })
            .collect();
    }

    pub fn has_armed_rules(&self) -> bool {
        self.rules.iter().any(|r| !r.disarmed)
    }

    pub fn reset_line_buffer(&mut self) {
        self.line_buf.clear();
        self.ansi_state = AnsiStripState::Normal;
        self.osc_len = 0;
        self.utf8_carry_len = 0;
        for rule in &mut self.rules {
            rule.fired_on_current_line = false;
        }
    }

    fn feed_char(&mut self, ch: char, now: Instant, hits: &mut Vec<TriggerHitEvent>) {
        match self.ansi_state {
            AnsiStripState::Normal => match ch {
                '\x1b' => self.ansi_state = AnsiStripState::Esc,
                '\n' | '\r' => {
                    // Evaluate before resetting so prompt updates overwritten with `\r` still match.
                    self.evaluate_current_line(now, hits);
                    self.line_buf.clear();
                    for rule in &mut self.rules {
                        rule.fired_on_current_line = false;
                    }
                }
                '\x08' => {
                    self.line_buf.pop();
                }
                c if c.is_control() && c != '\t' => {}
                c => {
                    self.line_buf.push(c);
                    if self.line_buf.len() > MAX_TRIGGER_LINE_BYTES {
                        let trim_at = self.line_buf.len() - (MAX_TRIGGER_LINE_BYTES / 2);
                        let mut boundary = trim_at;
                        while boundary < self.line_buf.len()
                            && !self.line_buf.is_char_boundary(boundary)
                        {
                            boundary += 1;
                        }
                        self.line_buf.drain(..boundary);
                    }
                }
            },
            AnsiStripState::Esc => {
                self.ansi_state = match ch {
                    '[' => AnsiStripState::Csi,
                    ']' => {
                        self.osc_len = 0;
                        AnsiStripState::Osc
                    }
                    _ => AnsiStripState::Normal,
                };
            }
            AnsiStripState::Csi => {
                if ('@'..='~').contains(&ch) {
                    self.ansi_state = AnsiStripState::Normal;
                } else if !('\x20'..='\x3f').contains(&ch) {
                    // Stray non-CSI byte (e.g. `\r`, `\n`, binary boot noise): abort CSI so
                    // malformed bytes never blindfold subsequent trigger lines.
                    self.ansi_state = AnsiStripState::Normal;
                    if matches!(ch, '\r' | '\n') {
                        self.feed_char(ch, now, hits);
                    }
                }
            }
            AnsiStripState::Osc => match ch {
                '\x07' => {
                    self.ansi_state = AnsiStripState::Normal;
                    self.osc_len = 0;
                }
                '\x1b' => {
                    self.ansi_state = AnsiStripState::OscEsc;
                    self.osc_len = 0;
                }
                '\r' | '\n' => {
                    // Unterminated OSC aborted at line boundary.
                    self.ansi_state = AnsiStripState::Normal;
                    self.osc_len = 0;
                    self.feed_char(ch, now, hits);
                }
                _ => {
                    self.osc_len += ch.len_utf8();
                    if self.osc_len >= MAX_TRIGGER_OSC_BYTES {
                        self.ansi_state = AnsiStripState::Normal;
                        self.osc_len = 0;
                    }
                }
            },
            AnsiStripState::OscEsc => {
                self.ansi_state = AnsiStripState::Normal;
            }
        }
    }

    fn feed_utf8_bytes(&mut self, mut slice: &[u8], now: Instant, hits: &mut Vec<TriggerHitEvent>) {
        while !slice.is_empty() {
            match std::str::from_utf8(slice) {
                Ok(valid) => {
                    for ch in valid.chars() {
                        self.feed_char(ch, now, hits);
                    }
                    break;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0 {
                        let valid = std::str::from_utf8(&slice[..valid_up_to]).expect("valid utf8");
                        for ch in valid.chars() {
                            self.feed_char(ch, now, hits);
                        }
                    }
                    match err.error_len() {
                        Some(invalid_len) => {
                            self.feed_char('\u{FFFD}', now, hits);
                            slice = &slice[valid_up_to + invalid_len..];
                        }
                        None => {
                            // Incomplete trailing multi-byte UTF-8 sequence split across UART reads.
                            let rem = &slice[valid_up_to..];
                            let n = rem.len().min(self.utf8_carry.len());
                            self.utf8_carry[..n].copy_from_slice(&rem[..n]);
                            self.utf8_carry_len = n;
                            break;
                        }
                    }
                }
            }
        }
    }

    /// Feed raw incoming serial bytes into the rolling ANSI-stripped line buffer and return any
    /// trigger hits immediately (supporting both newline-terminated lines AND prompt lines
    /// without trailing newlines such as `login: ` or `Hit any key to stop autoboot`).
    pub fn feed_bytes(&mut self, chunk: &[u8], now: Instant) -> Vec<TriggerHitEvent> {
        if !self.has_armed_rules() {
            return Vec::new();
        }

        let mut hits = Vec::new();
        let mut remaining = chunk;

        // Complete any pending multi-byte UTF-8 character carried over from the previous chunk.
        if self.utf8_carry_len > 0 && !remaining.is_empty() {
            let mut stitched = [0u8; 8];
            let carry_len = self.utf8_carry_len;
            stitched[..carry_len].copy_from_slice(&self.utf8_carry[..carry_len]);
            let take = remaining.len().min(4);
            stitched[carry_len..carry_len + take].copy_from_slice(&remaining[..take]);
            self.utf8_carry_len = 0;

            let combined = &stitched[..carry_len + take];
            let consumed_from_remaining = match std::str::from_utf8(combined) {
                Ok(valid) => {
                    for ch in valid.chars() {
                        self.feed_char(ch, now, &mut hits);
                    }
                    take
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0 {
                        let valid =
                            std::str::from_utf8(&combined[..valid_up_to]).expect("valid utf8");
                        for ch in valid.chars() {
                            self.feed_char(ch, now, &mut hits);
                        }
                        valid_up_to.saturating_sub(carry_len)
                    } else if let Some(invalid_len) = err.error_len() {
                        self.feed_char('\u{FFFD}', now, &mut hits);
                        if invalid_len < carry_len {
                            let leftover = carry_len - invalid_len;
                            let mut tail = [0u8; 4];
                            tail[..leftover].copy_from_slice(&stitched[invalid_len..carry_len]);
                            self.feed_utf8_bytes(&tail[..leftover], now, &mut hits);
                            0
                        } else {
                            invalid_len - carry_len
                        }
                    } else {
                        // Still incomplete (e.g., 1-byte chunks of a 3- or 4-byte UTF-8 char).
                        let n = combined.len().min(self.utf8_carry.len());
                        self.utf8_carry[..n].copy_from_slice(&combined[..n]);
                        self.utf8_carry_len = n;
                        take
                    }
                }
            };
            remaining = &remaining[consumed_from_remaining..];
        }

        self.feed_utf8_bytes(remaining, now, &mut hits);

        // Also match partial prompt lines that don't end with `\n` (e.g. `rpi5 login: `).
        if !self.line_buf.is_empty() {
            self.evaluate_current_line(now, &mut hits);
        }

        hits
    }

    /// Drain all scheduled auto-replies whose `delay_ms` deadline has elapsed.
    pub fn take_due_replies(&mut self, now: Instant) -> Vec<PendingTriggerReply> {
        if self.pending_replies.is_empty() {
            return Vec::new();
        }
        let mut due = Vec::new();
        let mut remaining = Vec::with_capacity(self.pending_replies.len());
        for reply in self.pending_replies.drain(..) {
            if reply.due_at <= now {
                due.push(reply);
            } else {
                remaining.push(reply);
            }
        }
        self.pending_replies = remaining;
        due
    }

    fn evaluate_current_line(&mut self, now: Instant, hits: &mut Vec<TriggerHitEvent>) {
        if self.line_buf.is_empty() {
            return;
        }
        for rule in &mut self.rules {
            if rule.disarmed || rule.fired_on_current_line {
                continue;
            }
            if let Some(last) = rule.last_fired_at
                && !rule.cooldown.is_zero()
                && now.saturating_duration_since(last) < rule.cooldown
            {
                continue;
            }
            if !rule.matcher.is_match(&self.line_buf) {
                continue;
            }

            rule.fired_on_current_line = true;
            rule.last_fired_at = Some(now);
            let disarmed_one_shot = if rule.one_shot {
                rule.disarmed = true;
                true
            } else {
                false
            };

            if let (Some(payload), Some(echo)) = (&rule.reply_bytes, &rule.reply_echo)
                && self.pending_replies.len() < MAX_PENDING_REPLIES
            {
                self.pending_replies.push(PendingTriggerReply {
                    due_at: now + rule.delay,
                    payload: payload.clone(),
                    echo_line: echo.clone(),
                });
            }

            let preview: String = self.line_buf.trim().chars().take(120).collect();
            hits.push(TriggerHitEvent {
                trigger_id: rule.id.clone(),
                trigger_name: rule.name.clone(),
                action: rule.action,
                matched_line: preview,
                disarmed_one_shot,
            });
        }
    }
}

/// Encode a trigger reply payload into raw wire bytes (ASCII + LineEnding or HEX bytes).
pub fn encode_trigger_reply(
    payload: &str,
    hex_mode: bool,
    line_ending: LineEnding,
) -> Option<Vec<u8>> {
    if hex_mode {
        parse_hex_bytes(payload).ok()
    } else {
        let eol = line_ending.bytes();
        if payload.is_empty() && eol.is_empty() {
            return None;
        }
        let mut out = Vec::with_capacity(payload.len() + eol.len());
        out.extend_from_slice(payload.as_bytes());
        out.extend_from_slice(eol);
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::SavedLineEnding;

    #[test]
    fn matches_prompt_without_newline_and_prevents_double_fire_on_partial_line() {
        let rule = AutoTrigger {
            id: "t1".into(),
            name: "Auto Login".into(),
            enabled: true,
            pattern: "login:".into(),
            use_regex: false,
            case_sensitive: false,
            action: TriggerAction::Reply,
            reply_payload: "root".into(),
            reply_hex: false,
            reply_line_ending: SavedLineEnding::Cr,
            delay_ms: 0,
            cooldown_ms: 0,
            one_shot: false,
        };
        let mut engine = TriggerEngine::new(&[rule]);
        let t0 = Instant::now();

        // ANSI-prefixed prompt arriving split across chunks with NO newline.
        assert!(engine.feed_bytes(b"\x1b[?2004hrpi5 log", t0).is_empty());
        let hits = engine.feed_bytes(b"in: ", t0 + Duration::from_millis(5));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].trigger_id, "t1");
        assert_eq!(hits[0].matched_line, "rpi5 login:");

        let replies = engine.take_due_replies(t0 + Duration::from_millis(5));
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0].payload, b"root\r");

        // Trailing characters on the same partial line must NOT re-trigger even with cooldown=0.
        assert!(
            engine
                .feed_bytes(b" ", t0 + Duration::from_millis(10))
                .is_empty()
        );
    }

    #[test]
    fn respects_cooldown_delay_one_shot_and_regex_hex_reply() {
        let rules = vec![
            AutoTrigger {
                id: "uboot".into(),
                name: "Stop U-Boot".into(),
                enabled: true,
                pattern: r"Hit any key.*autoboot".into(),
                use_regex: true,
                case_sensitive: false,
                action: TriggerAction::Reply,
                reply_payload: String::new(), // empty ASCII + CrLf sends Enter!
                reply_hex: false,
                reply_line_ending: SavedLineEnding::CrLf,
                delay_ms: 100,
                cooldown_ms: 500,
                one_shot: true,
            },
            AutoTrigger {
                id: "panic".into(),
                name: "Panic Watchdog".into(),
                enabled: true,
                pattern: "Kernel panic".into(),
                use_regex: false,
                case_sensitive: true,
                action: TriggerAction::StopAndAlert,
                reply_payload: String::new(),
                reply_hex: false,
                reply_line_ending: SavedLineEnding::None,
                delay_ms: 0,
                cooldown_ms: 1_000,
                one_shot: false,
            },
        ];

        let mut engine = TriggerEngine::new(&rules);
        let t0 = Instant::now();

        let hits = engine.feed_bytes(b"Hit any key to stop autoboot:  3 ", t0);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].disarmed_one_shot);
        // Reply is delayed by 100ms, so not due at +50ms, due at +100ms.
        assert!(engine.take_due_replies(t0 + Duration::from_millis(50)).is_empty());
        let due = engine.take_due_replies(t0 + Duration::from_millis(100));
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].payload, b"\r\n");

        // One-shot rule stays disarmed on a subsequent line.
        assert!(
            engine
                .feed_bytes(
                    b"\nHit any key to stop autoboot:  2 \n",
                    t0 + Duration::from_secs(2)
                )
                .is_empty()
        );

        // Case-sensitive watchdog ignores lowercase, fires on exact match, respects cooldown.
        assert!(
            engine
                .feed_bytes(b"kernel panic ignored\n", t0 + Duration::from_secs(3))
                .is_empty()
        );
        let panic_hits = engine.feed_bytes(
            b"[ 12.3] Kernel panic - not syncing\n",
            t0 + Duration::from_secs(3),
        );
        assert_eq!(panic_hits.len(), 1);
        assert_eq!(panic_hits[0].action, TriggerAction::StopAndAlert);

        // Within 1000ms cooldown -> suppressed.
        assert!(
            engine
                .feed_bytes(b"Kernel panic again\n", t0 + Duration::from_millis(3500))
                .is_empty()
        );
        // After cooldown -> fires again.
        assert_eq!(
            engine
                .feed_bytes(b"Kernel panic after cooldown\n", t0 + Duration::from_secs(5))
                .len(),
            1
        );
    }

    #[test]
    fn matches_split_utf8_and_recovers_from_unterminated_csi_and_osc() {
        let rules = vec![AutoTrigger {
            id: String::from("utf8-err"),
            name: String::from("CJKAlert"),
            enabled: true,
            pattern: String::from("故障"),
            use_regex: false,
            case_sensitive: false,
            action: TriggerAction::Alert,
            reply_payload: String::new(),
            reply_hex: false,
            reply_line_ending: SavedLineEnding::None,
            delay_ms: 0,
            cooldown_ms: 0,
            one_shot: false,
        }];
        let mut engine = TriggerEngine::new(&rules);
        let t0 = Instant::now();

        // Feed malformed unterminated CSI + OSC followed by a UTF-8 keyword split byte-by-byte.
        assert!(engine.feed_bytes(b"\x1b[12\r\n\x1b]0;unterminated\r\n", t0).is_empty());
        let payload = "检测故障\n".as_bytes();
        let mut total_hits = 0usize;
        for &byte in payload {
            total_hits += engine.feed_bytes(&[byte], t0).len();
        }
        assert_eq!(total_hits, 1, "split UTF-8 trigger must still match after noisy ANSI escapes");
    }

    #[test]
    fn selective_rearm_preserves_other_disarmed_oneshots() {
        let make_rule = |id: &str, pat: &str| AutoTrigger {
            id: id.to_owned(),
            name: id.to_owned(),
            enabled: true,
            pattern: pat.to_owned(),
            use_regex: false,
            case_sensitive: true,
            action: TriggerAction::Alert,
            reply_payload: String::new(),
            reply_hex: false,
            reply_line_ending: SavedLineEnding::None,
            delay_ms: 0,
            cooldown_ms: 0,
            one_shot: true,
        };
        let rules = vec![make_rule("t1", "ALPHA"), make_rule("t2", "BETA")];
        let mut engine = TriggerEngine::new(&rules);
        let t0 = Instant::now();

        // Fire both one-shots -> both become disarmed.
        assert_eq!(engine.feed_bytes(b"ALPHA\nBETA\n", t0).len(), 2);
        assert!(engine.feed_bytes(b"ALPHA\nBETA\n", t0 + Duration::from_secs(1)).is_empty());

        // Selectively re-arm ONLY t1 -> t1 fires, t2 remains disarmed.
        engine.update_rules_with_rearm(&rules, false, &[String::from("t1")]);
        let hits = engine.feed_bytes(b"ALPHA\nBETA\n", t0 + Duration::from_secs(2));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].trigger_id, "t1");

        // Re-arm all -> both t1 and t2 fire again.
        engine.update_rules_with_rearm(&rules, true, &[]);
        let hits_all = engine.feed_bytes(b"ALPHA\nBETA\n", t0 + Duration::from_secs(3));
        assert_eq!(hits_all.len(), 2);
    }
}
