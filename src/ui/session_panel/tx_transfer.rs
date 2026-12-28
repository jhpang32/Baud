use std::time::Duration;

use gpui_kit::{Context, Focusable as _, KeyDownEvent, PathPromptOptions, Pixels, SharedString, Window};

use crate::core::serial::{HexChecksum, LineEnding, parse_hex_bytes};
use crate::core::session::SessionStatus;
use crate::core::transfer::{
    MAX_RAW_CHUNK_BYTES, MAX_RAW_DELAY_MS, RawSendMode, TransferDirection, TransferProtocol,
    TransferRequest, detect_likely_binary_file,
};
use crate::core::zmodem::ZmodemOffer;
use crate::ui::broadcast::{self, BroadcastMode};
use crate::ui::config_store;
use crate::ui::i18n::{self, Language};

use super::helpers::{
    parse_bounded_ms, parse_repeat_interval_ms, resolve_clean_abs_path, reveal_in_file_explorer,
};
use super::{
    MAX_TX_HISTORY, MAX_TX_REPEAT_MS, MIN_TX_REPEAT_MS, SessionPanel, TX_COMPACT_HEIGHT,
    TX_EXPANDED_HEIGHT, TX_MAX_HEIGHT, TX_MIN_HEIGHT, TX_MULTILINE_THRESHOLD,
};

impl SessionPanel {    pub(crate) fn toggle_serial_params_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_read_only_viewer() {
            return;
        }
        self.serial_params_open = !self.serial_params_open;
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn toggle_dtr(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = !self.session.modem_lines().dtr;
        match self.session.set_dtr(next) {
            Ok(()) => {
                self.persist_current_port_profile(cx);
                let state_zh = if next { "高 (ON)" } else { "低 (OFF)" };
                let state_en = if next { "HIGH (ON)" } else { "LOW (OFF)" };
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("DTR 信号已设为{state_zh}")),
                    Language::En => SharedString::from(format!("DTR set to {state_en}")),
                };
            }
            Err(err) => {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("设置 DTR 失败: {err}")),
                    Language::En => SharedString::from(format!("Failed to set DTR: {err}")),
                };
            }
        }
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn toggle_rts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let framing = self.selected_framing(cx);
        if framing.flow_control == serialport::FlowControl::Hardware {
            self.status_message = SharedString::new_static(i18n::t(cx).rts_hw_flow_tooltip);
            cx.notify();
            return;
        }
        let next = !self.session.modem_lines().rts;
        match self.session.set_rts(next) {
            Ok(()) => {
                self.persist_current_port_profile(cx);
                let state_zh = if next { "高 (ON)" } else { "低 (OFF)" };
                let state_en = if next { "HIGH (ON)" } else { "LOW (OFF)" };
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("RTS 信号已设为{state_zh}")),
                    Language::En => SharedString::from(format!("RTS set to {state_en}")),
                };
            }
            Err(err) => {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("设置 RTS 失败: {err}")),
                    Language::En => SharedString::from(format!("Failed to set RTS: {err}")),
                };
            }
        }
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn is_tx_multiline(&self) -> bool {
        self.tx_height > TX_MULTILINE_THRESHOLD
    }

    pub(crate) fn start_tx_resize(&mut self, mouse_y: Pixels, cx: &mut Context<Self>) {
        self.tx_resize_drag = Some((mouse_y, self.tx_height));
        cx.notify();
    }

    pub(super) fn update_tx_resize(&mut self, mouse_y: Pixels, cx: &mut Context<Self>) {
        if let Some((start_y, start_h)) = self.tx_resize_drag {
            let delta = start_y - mouse_y;
            let next_h = (start_h + delta).clamp(TX_MIN_HEIGHT, TX_MAX_HEIGHT);
            if next_h != self.tx_height {
                self.tx_height = next_h;
                cx.notify();
            }
        }
    }

    pub(super) fn end_tx_resize(&mut self, cx: &mut Context<Self>) {
        if self.tx_resize_drag.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn toggle_tx_multiline_height(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_tx_multiline() {
            self.tx_height = TX_COMPACT_HEIGHT;
        } else {
            self.tx_height = TX_EXPANDED_HEIGHT;
        }
        self.tx_input.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    pub(crate) fn on_tx_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        if ks.key != "enter" {
            return;
        }
        let mods = &ks.modifiers;

        // Ctrl+Enter / Cmd+Enter always sends immediately (in both single-line and multi-line modes).
        if (mods.control || mods.platform) && !mods.alt {
            cx.stop_propagation();
            self.send_tx_input(window, cx);
            return;
        }

        // Shift+Enter in compact mode expands the box and lets Textarea insert the newline.
        if mods.shift && !self.is_tx_multiline() {
            self.tx_height = TX_EXPANDED_HEIGHT;
            cx.notify();
            return;
        }

        // Plain Enter in compact 1-line mode (with no existing newlines) sends immediately;
        // in expanded multi-line mode, plain Enter inserts a newline naturally.
        if !mods.shift && !mods.alt && !mods.platform && !self.is_tx_multiline() {
            let has_newline = self.tx_input.read(cx).value().contains('\n');
            if !has_newline {
                cx.stop_propagation();
                self.send_tx_input(window, cx);
            }
        }
    }

    pub(crate) fn toggle_tx_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_read_only_viewer() {
            return;
        }
        self.tx_bar_open = !self.tx_bar_open;
        if self.tx_bar_open {
            // Defer focus until after the current keystroke's WM_CHAR finishes on Windows
            // so stray characters never leak into the TX input when opened via Ctrl+`.
            cx.defer_in(window, |this, window, cx| {
                if this.tx_bar_open {
                    this.tx_input.focus_handle(cx).focus(window, cx);
                }
            });
        } else {
            self.tx_resize_drag = None;
            // Return focus to the active viewport so keyboard shortcuts (including Ctrl+`)
            // continue working immediately after the TX bar unmounts.
            self.focus_active_viewport(window, cx);
            cx.defer_in(window, |this, window, cx| {
                if !this.tx_bar_open {
                    this.focus_active_viewport(window, cx);
                }
            });
        }
        cx.notify();
    }

    pub(crate) fn toggle_tx_hex_mode(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.tx_hex_mode = !self.tx_hex_mode;
        let t = i18n::t(cx);
        self.status_message = SharedString::new_static(if self.tx_hex_mode {
            t.status_tx_mode_hex
        } else {
            t.status_tx_mode_ascii
        });
        self.persist_current_port_profile(cx);
        cx.notify();
    }

    pub(crate) fn set_tx_hex_checksum(
        &mut self,
        checksum: HexChecksum,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tx_hex_checksum = checksum;
        let zh = i18n::lang(cx) == Language::Zh;
        self.status_message = if checksum.is_enabled() {
            let name = checksum.menu_label(zh);
            if zh {
                SharedString::from(format!("HEX 自动校验已设为 {name}"))
            } else {
                SharedString::from(format!("HEX auto checksum set to {name}"))
            }
        } else if zh {
            SharedString::new_static("HEX 自动校验已关闭")
        } else {
            SharedString::new_static("HEX auto checksum disabled")
        };
        self.persist_current_port_profile(cx);
        cx.notify();
    }

    pub(crate) fn cycle_tx_line_ending(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.tx_line_ending = self.tx_line_ending.cycle();
        let eol = self.tx_line_ending.label();
        self.status_message = match i18n::lang(cx) {
            Language::Zh => SharedString::from(format!("ASCII 发送行尾符已切换为 {eol}")),
            Language::En => SharedString::from(format!("ASCII TX line ending set to {eol}")),
        };
        self.persist_current_port_profile(cx);
        cx.notify();
    }

    pub(crate) fn toggle_tx_echo(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let next = !self.session.tx_echo();
        self.session.set_tx_echo(next);
        let t = i18n::t(cx);
        self.status_message = SharedString::new_static(if next {
            t.status_tx_echo_on
        } else {
            t.status_tx_echo_off
        });
        cx.notify();
    }

    pub(super) fn receive_broadcast_payload(
        &mut self,
        raw: &str,
        hex_mode: bool,
        hex_checksum: HexChecksum,
        line_ending: LineEnding,
        cx: &mut Context<Self>,
    ) -> Result<(usize, Option<String>), String> {
        let res = if hex_mode {
            self.session
                .send_hex_with_checksum(raw, hex_checksum)
                .map(|out| (out.total_bytes, out.checksum_hex))
        } else {
            self.session
                .send_ascii(raw, line_ending)
                .map(|bytes| (bytes, None))
        };
        match res {
            Ok((bytes, ck)) => {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("收到广播发送 {bytes} 字节")),
                    Language::En => SharedString::from(format!("Broadcast TX received ({bytes} B)")),
                };
                cx.notify();
                Ok((bytes, ck))
            }
            Err(err) => Err(err.to_string()),
        }
    }

    pub(super) fn receive_broadcast_break(
        &mut self,
        duration_ms: u64,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        match self.session.send_break(duration_ms) {
            Ok(()) => {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::new_static("收到广播 UART Break (250ms)"),
                    Language::En => SharedString::new_static("Broadcast UART Break (250ms)"),
                };
                cx.notify();
                Ok(())
            }
            Err(err) => Err(err.to_string()),
        }
    }

    /// Dispatch an ASCII or HEX+Checksum payload either locally (when Broadcast is Off)
    /// or across all ready selected tabs (when Broadcast is Active).
    pub(super) fn dispatch_tx_payload(
        &mut self,
        raw: &str,
        hex_mode: bool,
        hex_checksum: HexChecksum,
        line_ending: LineEnding,
        cx: &mut Context<Self>,
    ) -> Result<(usize, usize, usize, Option<String>, bool), String> {
        if hex_mode {
            parse_hex_bytes(raw).map_err(|err| err.to_string())?;
        }

        if !broadcast::is_active(cx) {
            let (bytes, ck) = if hex_mode {
                let out = self
                    .session
                    .send_hex_with_checksum(raw, hex_checksum)
                    .map_err(|err| err.to_string())?;
                (out.total_bytes, out.checksum_hex)
            } else {
                let bytes = self
                    .session
                    .send_ascii(raw, line_ending)
                    .map_err(|err| err.to_string())?;
                (bytes, None)
            };
            return Ok((bytes, 1, 0, ck, false));
        }

        let plan = broadcast::resolve_targets(self.panel_uid, cx);
        let mut sent_ports = 0usize;
        let mut skipped_ports = plan.skipped_peers;
        let mut bytes_sent = 0usize;
        let mut checksum_hex: Option<String> = None;
        let mut first_err: Option<String> = None;

        if plan.origin_selected {
            let local_connected = matches!(self.session.status(), SessionStatus::Connected);
            let local_transferring = self.session.is_transferring();
            if local_connected && !local_transferring {
                let res = if hex_mode {
                    self.session
                        .send_hex_with_checksum(raw, hex_checksum)
                        .map(|out| (out.total_bytes, out.checksum_hex))
                } else {
                    self.session
                        .send_ascii(raw, line_ending)
                        .map(|bytes| (bytes, None))
                };
                match res {
                    Ok((bytes, ck)) => {
                        sent_ports += 1;
                        bytes_sent = bytes;
                        checksum_hex = ck;
                    }
                    Err(err) => {
                        skipped_ports += 1;
                        first_err = Some(err.to_string());
                    }
                }
            } else if broadcast::mode(cx) == BroadcastMode::Selected || local_transferring {
                skipped_ports += 1;
            }
        }

        for peer in plan.ready_peers {
            let res = peer.update(cx, |panel, cx| {
                panel.receive_broadcast_payload(raw, hex_mode, hex_checksum, line_ending, cx)
            });
            match res {
                Ok((bytes, ck)) => {
                    sent_ports += 1;
                    if bytes_sent == 0 {
                        bytes_sent = bytes;
                        checksum_hex = ck;
                    }
                }
                Err(err) => {
                    skipped_ports += 1;
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }

        if sent_ports == 0 {
            let fallback = match i18n::lang(cx) {
                Language::Zh => String::from("没有可用的已连接广播目标串口"),
                Language::En => String::from("no connected broadcast target ports"),
            };
            return Err(first_err.unwrap_or(fallback));
        }

        Ok((bytes_sent, sent_ports, skipped_ports, checksum_hex, true))
    }

    pub(crate) fn send_tx_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = i18n::t(cx);
        let raw = self.tx_input.read(cx).value().to_string();
        if raw.is_empty() && self.tx_hex_mode {
            self.status_message = SharedString::new_static(t.status_tx_hex_empty);
            cx.notify();
            return;
        }

        let (bytes_sent, sent_ports, skipped_ports, checksum_hex, is_broadcast) = match self
            .dispatch_tx_payload(
                &raw,
                self.tx_hex_mode,
                self.tx_hex_checksum,
                self.tx_line_ending,
                cx,
            ) {
            Ok(out) => out,
            Err(err) => {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("发送失败: {err}")),
                    Language::En => SharedString::from(format!("TX failed: {err}")),
                };
                cx.notify();
                return;
            }
        };

        let checksum_tag = checksum_hex
            .map(|ck| format!("HEX + {}: {ck}", self.tx_hex_checksum.short_label()));

        if !raw.is_empty() && self.tx_history.last().map(String::as_str) != Some(raw.as_str()) {
            self.tx_history.push(raw.clone());
            if self.tx_history.len() > MAX_TX_HISTORY {
                self.tx_history.remove(0);
            }
            let cmd = raw.clone();
            config_store::update(cx, |cfg| {
                cfg.push_tx_history(cmd);
            });
        }
        self.tx_history_cursor = None;
        self.tx_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        let mode = checksum_tag.unwrap_or_else(|| {
            if self.tx_hex_mode {
                String::from("HEX")
            } else {
                self.tx_line_ending.label().to_owned()
            }
        });
        self.status_message = if is_broadcast {
            match (i18n::lang(cx), skipped_ports) {
                (Language::Zh, 0) => SharedString::from(format!(
                    "已广播 {bytes_sent} 字节 → {sent_ports} 个串口 ({mode})"
                )),
                (Language::Zh, skip) => SharedString::from(format!(
                    "已广播 {bytes_sent} 字节 → {sent_ports} 个串口，跳过 {skip} 个 ({mode})"
                )),
                (Language::En, 0) => SharedString::from(format!(
                    "Broadcast {bytes_sent} B → {sent_ports} port(s) ({mode})"
                )),
                (Language::En, skip) => SharedString::from(format!(
                    "Broadcast {bytes_sent} B → {sent_ports} port(s), {skip} skipped ({mode})"
                )),
            }
        } else {
            match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!("已发送 {bytes_sent} 字节 ({mode})")),
                Language::En => SharedString::from(format!("TX queued {bytes_sent} bytes ({mode})")),
            }
        };
        cx.notify();
    }

    pub(crate) fn toggle_tx_repeat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tx_repeat_running {
            self.stop_tx_repeat(true, cx);
            self.focus_active_viewport(window, cx);
            return;
        }

        let t = i18n::t(cx);
        let local_connected = matches!(self.session.status(), SessionStatus::Connected);
        let bcast_ready = broadcast::ready_target_count_for(
            self.panel_uid,
            local_connected,
            self.session.is_transferring(),
            cx,
        );
        let can_send = if broadcast::is_active(cx) {
            bcast_ready > 0
        } else {
            local_connected
        };
        if !can_send {
            self.status_message = SharedString::new_static(if broadcast::is_active(cx) {
                t.bcast_no_targets_tooltip
            } else {
                t.tx_send_disabled_tooltip
            });
            cx.notify();
            return;
        }

        let interval_raw = self.tx_repeat_input.read(cx).value().to_string();
        let Some(interval_ms) = parse_repeat_interval_ms(&interval_raw) else {
            self.status_message = match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!(
                    "定时间隔无效，请输入 {MIN_TX_REPEAT_MS}–{MAX_TX_REPEAT_MS} ms 之间的整数"
                )),
                Language::En => SharedString::from(format!(
                    "Invalid interval — enter {MIN_TX_REPEAT_MS}–{MAX_TX_REPEAT_MS} ms"
                )),
            };
            cx.notify();
            return;
        };

        let payload = self.tx_input.read(cx).value().to_string();
        let hex_mode = self.tx_hex_mode;
        let hex_checksum = self.tx_hex_checksum;
        let line_ending = self.tx_line_ending;

        if hex_mode {
            if payload.trim().is_empty() {
                self.status_message = SharedString::new_static(t.status_tx_hex_empty);
                cx.notify();
                return;
            }
            if let Err(err) = parse_hex_bytes(&payload) {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("HEX 格式错误: {err}")),
                    Language::En => SharedString::from(format!("Invalid HEX: {err}")),
                };
                cx.notify();
                return;
            }
        } else if payload.is_empty() && line_ending == LineEnding::None {
            self.status_message = match i18n::lang(cx) {
                Language::Zh => SharedString::new_static("定时发送内容不能为空（行尾符为 None）"),
                Language::En => {
                    SharedString::new_static("Cannot loop empty payload when line ending is None")
                }
            };
            cx.notify();
            return;
        }

        // Send frame #1 immediately so the user sees instant feedback, keeping `tx_input` intact.
        let (first_bytes, first_ports, _, _, first_bcast) = match self
            .dispatch_tx_payload(&payload, hex_mode, hex_checksum, line_ending, cx)
        {
            Ok(out) => out,
            Err(err) => {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("定时发送失败: {err}")),
                    Language::En => SharedString::from(format!("Cyclic TX failed: {err}")),
                };
                cx.notify();
                return;
            }
        };

        if !payload.is_empty()
            && self.tx_history.last().map(String::as_str) != Some(payload.as_str())
        {
            self.tx_history.push(payload.clone());
            if self.tx_history.len() > MAX_TX_HISTORY {
                self.tx_history.remove(0);
            }
            let hist_cmd = payload.clone();
            config_store::update(cx, |cfg| {
                cfg.push_tx_history(hist_cmd);
            });
            self.synced_config_rev = config_store::revision(cx);
        }

        self.tx_repeat_running = true;
        self.tx_repeat_count = 1;
        self.status_message = if first_bcast {
            match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!(
                    "定时广播中 #1 → {first_ports} 个串口（{first_bytes} 字节 / 每 {interval_ms} ms）"
                )),
                Language::En => SharedString::from(format!(
                    "Broadcast loop #1 → {first_ports} port(s) ({first_bytes} B / {interval_ms} ms)"
                )),
            }
        } else {
            match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!(
                    "定时循环发送中 #1（{first_bytes} 字节 / 每 {interval_ms} ms）"
                )),
                Language::En => SharedString::from(format!(
                    "Cyclic TX #1 ({first_bytes} B every {interval_ms} ms)"
                )),
            }
        };

        let interval = Duration::from_millis(interval_ms);
        self.tx_repeat_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(interval).await;
                let keep_going = this.update(cx, |panel, cx| {
                    if !panel.tx_repeat_running {
                        panel.tx_repeat_task = None;
                        cx.notify();
                        return false;
                    }
                    let res = panel.dispatch_tx_payload(
                        &payload,
                        hex_mode,
                        hex_checksum,
                        line_ending,
                        cx,
                    );
                    match res {
                        Ok((bytes, ports, _, _, is_bcast)) => {
                            panel.tx_repeat_count = panel.tx_repeat_count.saturating_add(1);
                            let count = panel.tx_repeat_count;
                            panel.status_message = if is_bcast {
                                match i18n::lang(cx) {
                                    Language::Zh => SharedString::from(format!(
                                        "定时广播中 #{count} → {ports} 个串口（{bytes} 字节 / 每 {interval_ms} ms）"
                                    )),
                                    Language::En => SharedString::from(format!(
                                        "Broadcast loop #{count} → {ports} port(s) ({bytes} B / {interval_ms} ms)"
                                    )),
                                }
                            } else {
                                match i18n::lang(cx) {
                                    Language::Zh => SharedString::from(format!(
                                        "定时循环发送中 #{count}（{bytes} 字节 / 每 {interval_ms} ms）"
                                    )),
                                    Language::En => SharedString::from(format!(
                                        "Cyclic TX #{count} ({bytes} B every {interval_ms} ms)"
                                    )),
                                }
                            };
                            cx.notify();
                            true
                        }
                        Err(err) => {
                            panel.tx_repeat_running = false;
                            panel.tx_repeat_task = None;
                            panel.status_message = match i18n::lang(cx) {
                                Language::Zh => {
                                    SharedString::from(format!("定时发送已停止: {err}"))
                                }
                                Language::En => {
                                    SharedString::from(format!("Cyclic TX stopped: {err}"))
                                }
                            };
                            cx.notify();
                            false
                        }
                    }
                });
                match keep_going {
                    Ok(true) => {}
                    _ => break,
                }
            }
        }));
        cx.notify();
    }

    pub(crate) fn stop_tx_repeat(&mut self, announce: bool, cx: &mut Context<Self>) {
        let was_running = self.tx_repeat_running;
        let sent_count = self.tx_repeat_count;
        self.tx_repeat_running = false;
        self.tx_repeat_task = None;
        if announce && was_running {
            self.status_message = match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!("已停止定时发送（累计 {sent_count} 次）")),
                Language::En => SharedString::from(format!("Stopped cyclic TX ({sent_count} sent)")),
            };
        }
        if was_running {
            cx.notify();
        }
    }

    pub(crate) fn send_uart_break(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let t = i18n::t(cx);
        if !broadcast::is_active(cx) {
            match self.session.send_break(250) {
                Ok(()) => {
                    self.status_message = SharedString::new_static(t.status_break_sent);
                }
                Err(err) => {
                    self.status_message = match i18n::lang(cx) {
                        Language::Zh => SharedString::from(format!("Break 发送失败: {err}")),
                        Language::En => SharedString::from(format!("Break failed: {err}")),
                    };
                }
            }
            cx.notify();
            return;
        }

        let plan = broadcast::resolve_targets(self.panel_uid, cx);
        let mut sent_ports = 0usize;
        let mut skipped_ports = plan.skipped_peers;
        let mut first_err: Option<String> = None;

        if plan.origin_selected {
            let local_connected = matches!(self.session.status(), SessionStatus::Connected);
            let local_transferring = self.session.is_transferring();
            if local_connected && !local_transferring {
                match self.session.send_break(250) {
                    Ok(()) => sent_ports += 1,
                    Err(err) => {
                        skipped_ports += 1;
                        first_err = Some(err.to_string());
                    }
                }
            } else if broadcast::mode(cx) == BroadcastMode::Selected || local_transferring {
                skipped_ports += 1;
            }
        }

        for peer in plan.ready_peers {
            match peer.update(cx, |panel, cx| panel.receive_broadcast_break(250, cx)) {
                Ok(()) => sent_ports += 1,
                Err(err) => {
                    skipped_ports += 1;
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }

        self.status_message = if sent_ports > 0 {
            match (i18n::lang(cx), skipped_ports) {
                (Language::Zh, 0) => {
                    SharedString::from(format!("已广播 250ms UART Break → {sent_ports} 个串口"))
                }
                (Language::Zh, skip) => SharedString::from(format!(
                    "已广播 250ms UART Break → {sent_ports} 个串口（跳过 {skip} 个）"
                )),
                (Language::En, 0) => SharedString::from(format!(
                    "Broadcast 250ms UART Break → {sent_ports} port(s)"
                )),
                (Language::En, skip) => SharedString::from(format!(
                    "Broadcast 250ms UART Break → {sent_ports} port(s) ({skip} skipped)"
                )),
            }
        } else {
            let err = first_err.unwrap_or_else(|| {
                match i18n::lang(cx) {
                    Language::Zh => String::from("没有可用的已连接广播目标串口"),
                    Language::En => String::from("no connected broadcast target ports"),
                }
            });
            match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!("广播 Break 失败: {err}")),
                Language::En => SharedString::from(format!("Broadcast Break failed: {err}")),
            }
        };
        cx.notify();
    }

    pub(crate) fn recall_tx_history_prev(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tx_history.is_empty() {
            return;
        }
        let next_idx = match self.tx_history_cursor {
            None => self.tx_history.len() - 1,
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.tx_history_cursor = Some(next_idx);
        let value = self.tx_history[next_idx].clone();
        self.tx_input.update(cx, |input, cx| {
            input.set_value(value, window, cx);
        });
        cx.notify();
    }

    pub(crate) fn recall_tx_history_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tx_history.is_empty() {
            return;
        }
        match self.tx_history_cursor {
            None => {}
            Some(i) if i + 1 >= self.tx_history.len() => {
                self.tx_history_cursor = None;
                self.tx_input.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                });
            }
            Some(i) => {
                let next_idx = i + 1;
                self.tx_history_cursor = Some(next_idx);
                let value = self.tx_history[next_idx].clone();
                self.tx_input.update(cx, |input, cx| {
                    input.set_value(value, window, cx);
                });
            }
        }
        cx.notify();
    }


    pub(crate) fn prompt_send_raw_file(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = i18n::t(cx);
        if !matches!(self.session.status(), SessionStatus::Connected) {
            self.status_message = SharedString::new_static(t.xfer_not_connected_tooltip);
            cx.notify();
            return;
        }
        if self.session.is_transferring() {
            return;
        }

        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::new_static(t.xfer_pick_raw_prompt)),
        });

        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let path_for_io = path.clone();
            let (size, is_binary) = cx
                .background_executor()
                .spawn(async move {
                    let size = std::fs::metadata(&path_for_io).map_or(0, |m| m.len());
                    let is_binary = detect_likely_binary_file(&path_for_io);
                    (size, is_binary)
                })
                .await;
            let _ = this.update(cx, |panel, cx| {
                panel.raw_send_path = Some(path);
                panel.raw_send_file_size = size;
                panel.raw_send_chunk_mode = is_binary;
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn toggle_raw_send_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.raw_send_chunk_mode = !self.raw_send_chunk_mode;
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn cycle_raw_send_eol(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.raw_send_eol = self.raw_send_eol.cycle();
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn close_raw_send_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.raw_send_path = None;
        self.raw_send_file_size = 0;
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn confirm_start_raw_send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.raw_send_path.clone() else {
            return;
        };
        if !matches!(self.session.status(), SessionStatus::Connected) {
            self.status_message = SharedString::new_static(i18n::t(cx).xfer_not_connected_tooltip);
            cx.notify();
            return;
        }

        let delay_raw = self.raw_send_delay_input.read(cx).value().to_string();
        let Some(delay_ms) = parse_bounded_ms(&delay_raw, MAX_RAW_DELAY_MS) else {
            self.status_message = match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!(
                    "延时无效，请输入 0–{MAX_RAW_DELAY_MS} ms 之间的整数"
                )),
                Language::En => SharedString::from(format!(
                    "Invalid delay — enter 0–{MAX_RAW_DELAY_MS} ms"
                )),
            };
            cx.notify();
            return;
        };

        let mode = if self.raw_send_chunk_mode {
            let chunk_raw = self.raw_send_chunk_input.read(cx).value().to_string();
            let cleaned: String = chunk_raw
                .trim()
                .chars()
                .filter(|&c| c != ',' && c != '_')
                .collect();
            let Some(chunk_bytes) = cleaned
                .parse::<usize>()
                .ok()
                .filter(|&n| (1..=MAX_RAW_CHUNK_BYTES).contains(&n))
            else {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!(
                        "包长无效，请输入 1–{MAX_RAW_CHUNK_BYTES} B 之间的整数"
                    )),
                    Language::En => SharedString::from(format!(
                        "Invalid chunk size — enter 1–{MAX_RAW_CHUNK_BYTES} B"
                    )),
                };
                cx.notify();
                return;
            };
            RawSendMode::Chunk {
                chunk_bytes,
                delay_ms,
            }
        } else {
            RawSendMode::Line {
                line_ending: self.raw_send_eol,
                delay_ms,
            }
        };

        self.raw_send_path = None;
        self.raw_send_file_size = 0;
        self.start_file_transfer(
            TransferRequest {
                protocol: TransferProtocol::Raw(mode),
                direction: TransferDirection::Send,
                path,
            },
            cx,
        );
        self.focus_active_viewport(window, cx);
    }

    pub(crate) fn prompt_send_file(
        &mut self,
        protocol: TransferProtocol,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = i18n::t(cx);
        if !matches!(self.session.status(), SessionStatus::Connected) {
            self.status_message = SharedString::new_static(t.xfer_not_connected_tooltip);
            cx.notify();
            return;
        }
        if self.session.is_transferring() {
            return;
        }

        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::new_static(t.xfer_pick_send_prompt)),
        });

        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |panel, cx| {
                panel.start_file_transfer(
                    TransferRequest {
                        protocol,
                        direction: TransferDirection::Send,
                        path,
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    pub(crate) fn prompt_receive_file(
        &mut self,
        protocol: TransferProtocol,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = i18n::t(cx);
        if !matches!(self.session.status(), SessionStatus::Connected) {
            self.status_message = SharedString::new_static(t.xfer_not_connected_tooltip);
            cx.notify();
            return;
        }
        if self.session.is_transferring() {
            return;
        }

        if matches!(
            protocol,
            TransferProtocol::Ymodem | TransferProtocol::Zmodem
        ) {
            let rx = cx.prompt_for_paths(PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some(SharedString::new_static(t.xfer_pick_recv_dir_prompt)),
            });
            cx.spawn(async move |this, cx| {
                let Ok(Ok(Some(paths))) = rx.await else {
                    return;
                };
                let Some(dir) = paths.into_iter().next() else {
                    return;
                };
                let _ = this.update(cx, |panel, cx| {
                    panel.start_file_transfer(
                        TransferRequest {
                            protocol,
                            direction: TransferDirection::Receive,
                            path: dir,
                        },
                        cx,
                    );
                });
            })
            .detach();
        } else {
            let initial_dir = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
            let rx = cx.prompt_for_new_path(&initial_dir, Some("received.bin"));
            cx.spawn(async move |this, cx| {
                let Ok(Ok(Some(path))) = rx.await else {
                    return;
                };
                let _ = this.update(cx, |panel, cx| {
                    panel.start_file_transfer(
                        TransferRequest {
                            protocol,
                            direction: TransferDirection::Receive,
                            path,
                        },
                        cx,
                    );
                });
            })
            .detach();
        }
    }

    pub(super) fn start_file_transfer(&mut self, request: TransferRequest, cx: &mut Context<Self>) {
        self.stop_tx_repeat(false, cx);
        self.stop_command_sequence(false, cx);
        let protocol = request.protocol;
        let proto = protocol.short_label();
        let dir_is_send = request.direction == TransferDirection::Send;
        match self.session.start_transfer(request) {
            Ok(()) => {
                self.status_message = match (i18n::lang(cx), protocol) {
                    (Language::Zh, TransferProtocol::Raw(mode)) => {
                        SharedString::from(format!("正在灌入原始文件（{}）…", mode.summary_label()))
                    }
                    (Language::En, TransferProtocol::Raw(mode)) => {
                        SharedString::from(format!("Streaming raw file ({})…", mode.summary_label()))
                    }
                    (Language::Zh, _) => SharedString::from(if dir_is_send {
                        format!("{proto} 发送已启动，等待远端响应…")
                    } else {
                        format!("{proto} 接收已启动，等待远端发送…")
                    }),
                    (Language::En, _) => SharedString::from(if dir_is_send {
                        format!("{proto} send started, waiting for peer…")
                    } else {
                        format!("{proto} receive started, waiting for sender…")
                    }),
                };
                self.notify_tab_group(cx);
                if broadcast::is_active(cx) {
                    cx.refresh_windows();
                }
            }
            Err(err) => {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("无法启动文件传输: {err}")),
                    Language::En => SharedString::from(format!("Failed to start transfer: {err}")),
                };
            }
        }
        cx.notify();
    }

    pub(crate) fn cancel_file_transfer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.session.cancel_transfer();
        self.status_message = match i18n::lang(cx) {
            Language::Zh => SharedString::new_static("正在取消文件传输…"),
            Language::En => SharedString::new_static("Cancelling file transfer…"),
        };
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn dismiss_file_transfer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.session.dismiss_transfer();
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn reveal_received_file(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self
            .session
            .transfer()
            .and_then(|t| t.saved_path.as_deref())
        {
            let abs = resolve_clean_abs_path(path);
            if abs.exists()
                && let Err(err) = reveal_in_file_explorer(&abs)
            {
                self.status_message = SharedString::from(format!("Open folder failed: {err}"));
                cx.notify();
            }
        }
    }

    pub(super) fn handle_zmodem_offer(&mut self, offer: ZmodemOffer, cx: &mut Context<Self>) {
        if self.session.is_transferring()
            || self.zmodem_prompt_open
            || !matches!(self.session.status(), SessionStatus::Connected)
        {
            return;
        }
        self.zmodem_prompt_open = true;
        let t = i18n::t(cx);

        match offer {
            ZmodemOffer::Send => {
                let rx = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some(SharedString::new_static(t.xfer_auto_rz_prompt)),
                });
                cx.spawn(async move |this, cx| {
                    let chosen = match rx.await {
                        Ok(Ok(Some(paths))) => paths.into_iter().next(),
                        _ => None,
                    };
                    let _ = this.update(cx, |panel, cx| {
                        panel.zmodem_prompt_open = false;
                        if let Some(path) = chosen {
                            panel.start_file_transfer(
                                TransferRequest {
                                    protocol: TransferProtocol::Zmodem,
                                    direction: TransferDirection::Send,
                                    path,
                                },
                                cx,
                            );
                        } else {
                            // User cancelled file dialog — send ZMODEM cancel so remote `rz` exits cleanly.
                            panel.session.abort_zmodem_offer();
                        }
                    });
                })
                .detach();
            }
            ZmodemOffer::Receive => {
                let rx = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some(SharedString::new_static(t.xfer_auto_sz_prompt)),
                });
                cx.spawn(async move |this, cx| {
                    let chosen = match rx.await {
                        Ok(Ok(Some(paths))) => paths.into_iter().next(),
                        _ => None,
                    };
                    let _ = this.update(cx, |panel, cx| {
                        panel.zmodem_prompt_open = false;
                        if let Some(dir) = chosen {
                            panel.start_file_transfer(
                                TransferRequest {
                                    protocol: TransferProtocol::Zmodem,
                                    direction: TransferDirection::Receive,
                                    path: dir,
                                },
                                cx,
                            );
                        } else {
                            // User cancelled folder dialog — send ZMODEM cancel so remote `sz` exits cleanly.
                            panel.session.abort_zmodem_offer();
                        }
                    });
                })
                .detach();
            }
        }
    }

}
