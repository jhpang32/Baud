use std::time::Duration;

use gpui_kit::{App, Context, Focusable as _, SharedString, Window};

use crate::core::config::{
    AutoTrigger, CommandSequence, MAX_SEQUENCE_STEPS, MAX_STEP_DELAY_MS, MAX_TRIGGER_COOLDOWN_MS,
    MAX_TRIGGER_DELAY_MS, QuickCommand, SavedLineEnding, SequenceStep, TriggerAction,
};
use crate::core::serial::{HexChecksum, LineEnding, parse_hex_bytes};
use crate::core::session::SessionStatus;
use crate::core::trigger::TriggerHitEvent;
use crate::ui::broadcast;
use crate::ui::config_store;
use crate::ui::i18n::{self, Language};

use super::helpers::{parse_bounded_ms, parse_step_delay_ms};
use super::{
    DEFAULT_SEQ_STEP_DELAY_MS, DEFAULT_TRG_COOLDOWN_MS, DEFAULT_TRG_DELAY_MS,
    MAX_TX_HISTORY, MIN_INFINITE_SEQ_CYCLE_MS, SessionPanel, TX_EXPANDED_HEIGHT,
};
/// Active tab inside the right-side Quick Commands drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum QuickCommandsTab {
    #[default]
    Commands,
    Sequences,
    Triggers,
}

/// Live execution progress for a running [`CommandSequence`].
#[derive(Debug, Clone)]
pub(crate) struct ActiveSequenceRun {
    pub(crate) sequence_id: String,
    pub(crate) step_index: usize,
    pub(crate) total_steps: usize,
    pub(crate) iteration: u64,
}

impl SessionPanel {
    pub(crate) fn toggle_quick_commands_drawer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_read_only_viewer() {
            return;
        }
        self.quick_commands_open = !self.quick_commands_open;
        if !self.quick_commands_open {
            self.qc_editor_open = false;
            self.qc_editing_id = None;
            self.qc_editor_error = None;
            self.seq_editor_open = false;
            self.seq_editing_id = None;
            self.seq_editor_error = None;
            self.trg_editor_open = false;
            self.trg_editing_id = None;
            self.trg_editor_error = None;
            self.focus_active_viewport(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn set_qc_active_tab(
        &mut self,
        tab: QuickCommandsTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.qc_active_tab == tab {
            return;
        }
        self.qc_active_tab = tab;
        if tab != QuickCommandsTab::Commands {
            self.qc_editor_open = false;
            self.qc_editing_id = None;
            self.qc_editor_error = None;
        }
        if tab != QuickCommandsTab::Sequences {
            self.seq_editor_open = false;
            self.seq_editing_id = None;
            self.seq_editor_error = None;
        }
        if tab != QuickCommandsTab::Triggers {
            self.trg_editor_open = false;
            self.trg_editing_id = None;
            self.trg_editor_error = None;
        }
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn begin_add_quick_command(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.quick_commands_open = true;
        self.qc_editor_open = true;
        self.qc_editing_id = None;
        self.qc_editor_hex = self.tx_hex_mode;
        self.qc_editor_checksum = self.tx_hex_checksum;
        self.qc_editor_eol = self.tx_line_ending;
        self.qc_editor_error = None;
        let t = i18n::t(cx);
        let payload_ph = if self.qc_editor_hex {
            t.qc_payload_hex_placeholder
        } else {
            t.qc_payload_ascii_placeholder
        };
        self.qc_name_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        self.qc_payload_input.update(cx, |input, cx| {
            input.set_placeholder(payload_ph, window, cx);
            input.set_value("", window, cx);
        });
        cx.defer_in(window, |this, window, cx| {
            if this.qc_editor_open {
                this.qc_name_input.focus_handle(cx).focus(window, cx);
            }
        });
        cx.notify();
    }

    pub(crate) fn begin_edit_quick_command(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cmd) = self.quick_commands.iter().find(|c| c.id == id).cloned() else {
            return;
        };
        self.quick_commands_open = true;
        self.qc_editor_open = true;
        self.qc_editing_id = Some(cmd.id);
        self.qc_editor_hex = cmd.hex_mode;
        self.qc_editor_checksum = cmd.hex_checksum;
        self.qc_editor_eol = cmd.line_ending.into();
        self.qc_editor_error = None;
        let t = i18n::t(cx);
        let payload_ph = if self.qc_editor_hex {
            t.qc_payload_hex_placeholder
        } else {
            t.qc_payload_ascii_placeholder
        };
        self.qc_name_input.update(cx, |input, cx| {
            input.set_value(cmd.name, window, cx);
        });
        self.qc_payload_input.update(cx, |input, cx| {
            input.set_placeholder(payload_ph, window, cx);
            input.set_value(cmd.payload, window, cx);
        });
        cx.defer_in(window, |this, window, cx| {
            if this.qc_editor_open {
                this.qc_payload_input.focus_handle(cx).focus(window, cx);
            }
        });
        cx.notify();
    }

    pub(crate) fn cancel_quick_command_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.qc_editor_open = false;
        self.qc_editing_id = None;
        self.qc_editor_error = None;
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn toggle_qc_editor_hex(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.qc_editor_hex = !self.qc_editor_hex;
        self.qc_editor_error = None;
        let t = i18n::t(cx);
        let ph = if self.qc_editor_hex {
            t.qc_payload_hex_placeholder
        } else {
            t.qc_payload_ascii_placeholder
        };
        self.qc_payload_input.update(cx, |input, cx| {
            input.set_placeholder(ph, window, cx);
        });
        cx.notify();
    }

    pub(crate) fn set_qc_editor_checksum(&mut self, checksum: HexChecksum, cx: &mut Context<Self>) {
        self.qc_editor_checksum = checksum;
        cx.notify();
    }

    pub(crate) fn cycle_qc_editor_eol(&mut self, cx: &mut Context<Self>) {
        self.qc_editor_eol = self.qc_editor_eol.cycle();
        cx.notify();
    }

    pub(crate) fn commit_quick_command_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = self.qc_name_input.read(cx).value().trim().to_owned();
        let payload = self.qc_payload_input.read(cx).value().to_string();
        if payload.trim().is_empty() {
            self.qc_editor_error = Some(match i18n::lang(cx) {
                Language::Zh => SharedString::new_static("命令内容不能为空"),
                Language::En => SharedString::new_static("Command payload cannot be empty"),
            });
            cx.notify();
            return;
        }
        if self.qc_editor_hex
            && let Err(err) = parse_hex_bytes(&payload)
        {
            self.qc_editor_error = Some(match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!("HEX 格式错误: {err}")),
                Language::En => SharedString::from(format!("Invalid HEX: {err}")),
            });
            cx.notify();
            return;
        }

        let cmd = QuickCommand {
            id: self.qc_editing_id.clone().unwrap_or_default(),
            name,
            payload,
            hex_mode: self.qc_editor_hex,
            hex_checksum: if self.qc_editor_hex {
                self.qc_editor_checksum
            } else {
                HexChecksum::None
            },
            line_ending: SavedLineEnding::from(self.qc_editor_eol),
        };
        let label = cmd.display_name().to_owned();
        config_store::update(cx, |cfg| {
            cfg.upsert_quick_command(cmd);
        });
        self.quick_commands = config_store::read(cx).quick_commands;
        self.synced_config_rev = config_store::revision(cx);
        self.qc_editor_open = false;
        self.qc_editing_id = None;
        self.qc_editor_error = None;
        self.status_message = match i18n::lang(cx) {
            Language::Zh => SharedString::from(format!("已保存快捷命令“{label}”")),
            Language::En => SharedString::from(format!("Saved quick command \"{label}\"")),
        };
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn delete_quick_command(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let removed_name = self
            .quick_commands
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.display_name().to_owned());
        let id_owned = id.to_owned();
        config_store::update(cx, |cfg| {
            cfg.remove_quick_command(&id_owned);
        });
        self.quick_commands = config_store::read(cx).quick_commands;
        self.synced_config_rev = config_store::revision(cx);
        if self.qc_editing_id.as_deref() == Some(id) {
            self.qc_editor_open = false;
            self.qc_editing_id = None;
            self.qc_editor_error = None;
        }
        if let Some(name) = removed_name {
            self.status_message = match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!("已删除快捷命令“{name}”")),
                Language::En => SharedString::from(format!("Deleted quick command \"{name}\"")),
            };
        }
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn trigger_quick_command(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cmd) = self.quick_commands.iter().find(|c| c.id == id).cloned() else {
            return;
        };
        let local_connected = matches!(self.session.status(), SessionStatus::Connected);
        let bcast_active = broadcast::is_active(cx);
        let has_targets = if bcast_active {
            broadcast::ready_target_count_for(
                self.panel_uid,
                local_connected,
                self.session.is_transferring(),
                cx,
            ) > 0
        } else {
            local_connected
        };
        if !has_targets {
            self.fill_quick_command_to_tx(id, window, cx);
            self.status_message = SharedString::new_static(if bcast_active {
                i18n::t(cx).bcast_no_targets_tooltip
            } else {
                i18n::t(cx).qc_not_connected_hint
            });
            cx.notify();
            return;
        }

        let eol: LineEnding = cmd.line_ending.into();
        match self.dispatch_tx_payload(&cmd.payload, cmd.hex_mode, cmd.hex_checksum, eol, cx) {
            Ok((bytes_sent, sent_ports, skipped_ports, _, is_broadcast)) => {
                if !cmd.payload.is_empty()
                    && self.tx_history.last().map(String::as_str) != Some(cmd.payload.as_str())
                {
                    self.tx_history.push(cmd.payload.clone());
                    if self.tx_history.len() > MAX_TX_HISTORY {
                        self.tx_history.remove(0);
                    }
                    let hist_cmd = cmd.payload.clone();
                    config_store::update(cx, |cfg| {
                        cfg.push_tx_history(hist_cmd);
                    });
                    self.synced_config_rev = config_store::revision(cx);
                }
                let title = cmd.display_name();
                self.status_message = if is_broadcast {
                    match (i18n::lang(cx), skipped_ports) {
                        (Language::Zh, 0) => SharedString::from(format!(
                            "已广播快捷命令“{title}”→ {sent_ports} 个串口（{bytes_sent} 字节）"
                        )),
                        (Language::Zh, skip) => SharedString::from(format!(
                            "已广播快捷命令“{title}”→ {sent_ports} 个串口，跳过 {skip} 个（{bytes_sent} 字节）"
                        )),
                        (Language::En, 0) => SharedString::from(format!(
                            "Broadcast \"{title}\" → {sent_ports} port(s) ({bytes_sent} B)"
                        )),
                        (Language::En, skip) => SharedString::from(format!(
                            "Broadcast \"{title}\" → {sent_ports} port(s), {skip} skipped ({bytes_sent} B)"
                        )),
                    }
                } else {
                    match i18n::lang(cx) {
                        Language::Zh => SharedString::from(format!(
                            "已发送快捷命令“{title}”（{bytes_sent} 字节）"
                        )),
                        Language::En => {
                            SharedString::from(format!("Sent \"{title}\" ({bytes_sent} bytes)"))
                        }
                    }
                };
            }
            Err(err) => {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("快捷命令发送失败: {err}")),
                    Language::En => SharedString::from(format!("Quick command TX failed: {err}")),
                };
            }
        }
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn fill_quick_command_to_tx(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cmd) = self.quick_commands.iter().find(|c| c.id == id).cloned() else {
            return;
        };
        self.tx_bar_open = true;
        self.tx_hex_mode = cmd.hex_mode;
        self.tx_hex_checksum = cmd.hex_checksum;
        self.tx_line_ending = cmd.line_ending.into();
        if cmd.payload.contains('\n') && !self.is_tx_multiline() {
            self.tx_height = TX_EXPANDED_HEIGHT;
        }
        self.tx_input.update(cx, |input, cx| {
            input.set_value(cmd.payload, window, cx);
        });
        cx.defer_in(window, |this, window, cx| {
            if this.tx_bar_open {
                this.tx_input.focus_handle(cx).focus(window, cx);
            }
        });
        cx.notify();
    }

    pub(crate) fn begin_add_sequence(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quick_commands_open = true;
        self.qc_active_tab = QuickCommandsTab::Sequences;
        self.qc_editor_open = false;
        self.seq_editor_open = true;
        self.seq_editing_id = None;
        self.seq_draft_steps.clear();
        self.seq_draft_loop = false;
        self.seq_step_hex = self.tx_hex_mode;
        self.seq_step_eol = self.tx_line_ending;
        self.seq_editor_error = None;
        let t = i18n::t(cx);
        let step_ph = if self.seq_step_hex {
            t.seq_step_payload_hex_ph
        } else {
            t.seq_step_payload_ascii_ph
        };
        self.seq_name_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        self.seq_step_payload_input.update(cx, |input, cx| {
            input.set_placeholder(step_ph, window, cx);
            input.set_value("", window, cx);
        });
        self.seq_step_delay_input.update(cx, |input, cx| {
            input.set_value(DEFAULT_SEQ_STEP_DELAY_MS, window, cx);
        });
        cx.defer_in(window, |this, window, cx| {
            if this.seq_editor_open {
                this.seq_name_input.focus_handle(cx).focus(window, cx);
            }
        });
        cx.notify();
    }

    pub(crate) fn begin_edit_sequence(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(seq) = self.command_sequences.iter().find(|s| s.id == id).cloned() else {
            return;
        };
        self.quick_commands_open = true;
        self.qc_active_tab = QuickCommandsTab::Sequences;
        self.qc_editor_open = false;
        self.seq_editor_open = true;
        self.seq_draft_loop = seq.is_infinite();
        self.seq_editing_id = Some(seq.id);
        self.seq_draft_steps = seq.steps;
        self.seq_step_hex = false;
        self.seq_step_eol = LineEnding::CrLf;
        self.seq_editor_error = None;
        let t = i18n::t(cx);
        self.seq_name_input.update(cx, |input, cx| {
            input.set_value(seq.name, window, cx);
        });
        self.seq_step_payload_input.update(cx, |input, cx| {
            input.set_placeholder(t.seq_step_payload_ascii_ph, window, cx);
            input.set_value("", window, cx);
        });
        self.seq_step_delay_input.update(cx, |input, cx| {
            input.set_value(DEFAULT_SEQ_STEP_DELAY_MS, window, cx);
        });
        cx.defer_in(window, |this, window, cx| {
            if this.seq_editor_open {
                this.seq_step_payload_input
                    .focus_handle(cx)
                    .focus(window, cx);
            }
        });
        cx.notify();
    }

    pub(crate) fn cancel_sequence_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.seq_editor_open = false;
        self.seq_editing_id = None;
        self.seq_draft_steps.clear();
        self.seq_editor_error = None;
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn toggle_seq_step_hex(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.seq_step_hex = !self.seq_step_hex;
        self.seq_editor_error = None;
        let t = i18n::t(cx);
        let ph = if self.seq_step_hex {
            t.seq_step_payload_hex_ph
        } else {
            t.seq_step_payload_ascii_ph
        };
        self.seq_step_payload_input.update(cx, |input, cx| {
            input.set_placeholder(ph, window, cx);
        });
        cx.notify();
    }

    pub(crate) fn cycle_seq_step_eol(&mut self, cx: &mut Context<Self>) {
        self.seq_step_eol = self.seq_step_eol.cycle();
        cx.notify();
    }

    pub(crate) fn toggle_seq_draft_loop(&mut self, cx: &mut Context<Self>) {
        self.seq_draft_loop = !self.seq_draft_loop;
        cx.notify();
    }

    pub(super) fn build_pending_draft_step(&self, cx: &App) -> Result<Option<SequenceStep>, SharedString> {
        let payload = self.seq_step_payload_input.read(cx).value().to_string();
        if payload.trim().is_empty() {
            return Ok(None);
        }
        if self.seq_step_hex
            && let Err(err) = parse_hex_bytes(&payload)
        {
            return Err(match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!("步骤 HEX 格式错误: {err}")),
                Language::En => SharedString::from(format!("Invalid step HEX: {err}")),
            });
        }
        let delay_raw = self.seq_step_delay_input.read(cx).value().to_string();
        let Some(delay_ms) = parse_step_delay_ms(&delay_raw) else {
            return Err(match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!(
                    "延时必须为 0–{MAX_STEP_DELAY_MS} ms 整数"
                )),
                Language::En => SharedString::from(format!(
                    "Delay must be 0–{MAX_STEP_DELAY_MS} ms"
                )),
            });
        };
        Ok(Some(SequenceStep {
            payload,
            hex_mode: self.seq_step_hex,
            line_ending: SavedLineEnding::from(self.seq_step_eol),
            delay_ms,
        }))
    }

    pub(crate) fn add_sequence_draft_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.seq_draft_steps.len() >= MAX_SEQUENCE_STEPS {
            self.seq_editor_error = Some(match i18n::lang(cx) {
                Language::Zh => {
                    SharedString::from(format!("单个序列最多支持 {MAX_SEQUENCE_STEPS} 个步骤"))
                }
                Language::En => {
                    SharedString::from(format!("Maximum {MAX_SEQUENCE_STEPS} steps per sequence"))
                }
            });
            cx.notify();
            return;
        }
        match self.build_pending_draft_step(cx) {
            Ok(Some(step)) => {
                self.seq_draft_steps.push(step);
                self.seq_editor_error = None;
                self.seq_step_payload_input.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                });
                self.seq_step_payload_input
                    .focus_handle(cx)
                    .focus(window, cx);
            }
            Ok(None) => {
                self.seq_editor_error = Some(match i18n::lang(cx) {
                    Language::Zh => SharedString::new_static("请输入步骤命令内容"),
                    Language::En => SharedString::new_static("Enter a step command payload"),
                });
            }
            Err(err) => {
                self.seq_editor_error = Some(err);
            }
        }
        cx.notify();
    }

    pub(crate) fn move_sequence_draft_step(
        &mut self,
        index: usize,
        delta: isize,
        cx: &mut Context<Self>,
    ) {
        let len = self.seq_draft_steps.len();
        if index >= len {
            return;
        }
        let target = index as isize + delta;
        if target < 0 || target >= len as isize {
            return;
        }
        self.seq_draft_steps.swap(index, target as usize);
        cx.notify();
    }

    pub(crate) fn remove_sequence_draft_step(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.seq_draft_steps.len() {
            self.seq_draft_steps.remove(index);
            self.seq_editor_error = None;
            cx.notify();
        }
    }

    pub(crate) fn commit_sequence_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Convenience: if the user typed a step and pressed Save directly without clicking +,
        // validate and include that pending step automatically.
        match self.build_pending_draft_step(cx) {
            Ok(Some(step)) => {
                if self.seq_draft_steps.len() >= MAX_SEQUENCE_STEPS {
                    self.seq_editor_error = Some(match i18n::lang(cx) {
                        Language::Zh => SharedString::from(format!(
                            "单个序列最多支持 {MAX_SEQUENCE_STEPS} 个步骤"
                        )),
                        Language::En => SharedString::from(format!(
                            "Maximum {MAX_SEQUENCE_STEPS} steps per sequence"
                        )),
                    });
                    cx.notify();
                    return;
                }
                self.seq_draft_steps.push(step);
            }
            Ok(None) => {}
            Err(err) => {
                self.seq_editor_error = Some(err);
                cx.notify();
                return;
            }
        }

        if self.seq_draft_steps.is_empty() {
            self.seq_editor_error = Some(match i18n::lang(cx) {
                Language::Zh => SharedString::new_static("请至少添加一个命令步骤"),
                Language::En => SharedString::new_static("Add at least one step to the sequence"),
            });
            cx.notify();
            return;
        }

        let name = self.seq_name_input.read(cx).value().trim().to_owned();
        let seq = CommandSequence {
            id: self.seq_editing_id.clone().unwrap_or_default(),
            name,
            steps: std::mem::take(&mut self.seq_draft_steps),
            repeat_count: if self.seq_draft_loop { 0 } else { 1 },
        };
        let label = seq.display_name().to_owned();
        let edited_id = seq.id.clone();

        if self
            .active_sequence
            .as_ref()
            .is_some_and(|run| !edited_id.is_empty() && run.sequence_id == edited_id)
        {
            self.stop_command_sequence(false, cx);
        }

        config_store::update(cx, |cfg| {
            cfg.upsert_command_sequence(seq);
        });
        self.command_sequences = config_store::read(cx).command_sequences;
        self.synced_config_rev = config_store::revision(cx);
        self.seq_editor_open = false;
        self.seq_editing_id = None;
        self.seq_editor_error = None;
        self.status_message = match i18n::lang(cx) {
            Language::Zh => SharedString::from(format!("已保存命令序列“{label}”")),
            Language::En => SharedString::from(format!("Saved command sequence \"{label}\"")),
        };
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn delete_command_sequence(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .active_sequence
            .as_ref()
            .is_some_and(|run| run.sequence_id == id)
        {
            self.stop_command_sequence(false, cx);
        }
        let removed_name = self
            .command_sequences
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.display_name().to_owned());
        let id_owned = id.to_owned();
        config_store::update(cx, |cfg| {
            cfg.remove_command_sequence(&id_owned);
        });
        self.command_sequences = config_store::read(cx).command_sequences;
        self.synced_config_rev = config_store::revision(cx);
        if self.seq_editing_id.as_deref() == Some(id) {
            self.seq_editor_open = false;
            self.seq_editing_id = None;
            self.seq_draft_steps.clear();
            self.seq_editor_error = None;
        }
        if let Some(name) = removed_name {
            self.status_message = match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!("已删除命令序列“{name}”")),
                Language::En => SharedString::from(format!("Deleted command sequence \"{name}\"")),
            };
        }
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn toggle_run_command_sequence(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .active_sequence
            .as_ref()
            .is_some_and(|run| run.sequence_id == id)
        {
            self.stop_command_sequence(true, cx);
            self.focus_active_viewport(window, cx);
            return;
        }

        self.stop_command_sequence(false, cx);

        if !matches!(self.session.status(), SessionStatus::Connected)
            || self.session.is_transferring()
        {
            self.status_message = if self.session.is_transferring() {
                match i18n::lang(cx) {
                    Language::Zh => SharedString::new_static("文件传输进行中，无法启动命令序列"),
                    Language::En => SharedString::new_static(
                        "Cannot run command sequence while a file transfer is active",
                    ),
                }
            } else {
                SharedString::new_static(i18n::t(cx).tx_send_disabled_tooltip)
            };
            cx.notify();
            return;
        }

        let Some(seq) = self.command_sequences.iter().find(|s| s.id == id).cloned() else {
            return;
        };
        if seq.steps.is_empty() {
            return;
        }

        let total_steps = seq.steps.len();
        let seq_id = seq.id.clone();
        let seq_name = seq.display_name().to_owned();
        self.active_sequence = Some(ActiveSequenceRun {
            sequence_id: seq_id.clone(),
            step_index: 0,
            total_steps,
            iteration: 1,
        });
        cx.notify();

        self.seq_run_task = Some(cx.spawn(async move |this, cx| {
            let max_iters = if seq.is_infinite() {
                None
            } else {
                Some(u64::from(seq.repeat_count.max(1)))
            };
            let zero_delay_infinite = seq.is_infinite() && seq.total_delay_ms() == 0;
            let mut iteration = 1u64;

            loop {
                if let Some(limit) = max_iters
                    && iteration > limit
                {
                    break;
                }

                for (step_idx, step) in seq.steps.iter().enumerate() {
                    let step_ok = this.update(cx, |panel, cx| {
                        let still_this = panel
                            .active_sequence
                            .as_ref()
                            .is_some_and(|run| run.sequence_id == seq_id);
                        if !still_this
                            || !matches!(panel.session.status(), SessionStatus::Connected)
                        {
                            panel.active_sequence = None;
                            panel.seq_run_task = None;
                            cx.notify();
                            return false;
                        }

                        panel.active_sequence = Some(ActiveSequenceRun {
                            sequence_id: seq_id.clone(),
                            step_index: step_idx,
                            total_steps,
                            iteration,
                        });

                        let eol: LineEnding = step.line_ending.into();
                        let res = if step.hex_mode {
                            panel.session.send_hex(&step.payload)
                        } else {
                            panel.session.send_ascii(&step.payload, eol)
                        };

                        match res {
                            Ok(bytes) => {
                                panel.status_message = match i18n::lang(cx) {
                                    Language::Zh => SharedString::from(format!(
                                        "执行序列“{seq_name}” 第 {}/{total_steps} 步（{bytes} 字节）",
                                        step_idx + 1
                                    )),
                                    Language::En => SharedString::from(format!(
                                        "Sequence \"{seq_name}\" step {}/{total_steps} ({bytes} B)",
                                        step_idx + 1
                                    )),
                                };
                                cx.notify();
                                true
                            }
                            Err(err) => {
                                panel.active_sequence = None;
                                panel.seq_run_task = None;
                                panel.status_message = match i18n::lang(cx) {
                                    Language::Zh => SharedString::from(format!(
                                        "序列“{seq_name}”第 {} 步发送失败: {err}",
                                        step_idx + 1
                                    )),
                                    Language::En => SharedString::from(format!(
                                        "Sequence \"{seq_name}\" failed at step {}: {err}",
                                        step_idx + 1
                                    )),
                                };
                                cx.notify();
                                false
                            }
                        }
                    });

                    match step_ok {
                        Ok(true) => {}
                        _ => return,
                    }

                    let is_final_step_overall = max_iters.is_some_and(|limit| {
                        iteration == limit && step_idx + 1 == total_steps
                    });
                    let wait_ms = if is_final_step_overall {
                        0
                    } else if zero_delay_infinite && step_idx + 1 == total_steps {
                        MIN_INFINITE_SEQ_CYCLE_MS
                    } else {
                        u64::from(step.delay_ms)
                    };
                    if wait_ms > 0 {
                        cx.background_executor()
                            .timer(Duration::from_millis(wait_ms))
                            .await;
                    }
                }

                iteration = iteration.saturating_add(1);
            }

            let _ = this.update(cx, |panel, cx| {
                if panel
                    .active_sequence
                    .as_ref()
                    .is_some_and(|run| run.sequence_id == seq_id)
                {
                    panel.active_sequence = None;
                    panel.seq_run_task = None;
                    panel.status_message = match i18n::lang(cx) {
                        Language::Zh => SharedString::from(format!(
                            "命令序列“{seq_name}”执行完成（共 {total_steps} 步）"
                        )),
                        Language::En => SharedString::from(format!(
                            "Sequence \"{seq_name}\" completed ({total_steps} steps)"
                        )),
                    };
                    cx.notify();
                }
            });
        }));
        self.focus_active_viewport(window, cx);
    }

    pub(crate) fn stop_command_sequence(&mut self, announce: bool, cx: &mut Context<Self>) {
        self.seq_run_task = None;
        let stopped = self.active_sequence.take();
        if announce && stopped.is_some() {
            self.status_message = match i18n::lang(cx) {
                Language::Zh => SharedString::new_static("已停止命令序列执行"),
                Language::En => SharedString::new_static("Stopped command sequence"),
            };
        }
        if stopped.is_some() {
            cx.notify();
        }
    }

    pub(super) fn armed_trigger_count(&self) -> usize {
        if !self.triggers_armed {
            return 0;
        }
        self.auto_triggers
            .iter()
            .filter(|t| t.enabled && !self.trigger_disarmed_oneshots.contains(&t.id))
            .count()
    }

    pub(super) fn sync_triggers_to_session(&mut self) {
        self.sync_triggers_to_session_rearm(false, Vec::new());
    }

    pub(super) fn sync_triggers_to_session_rearm(
        &mut self,
        rearm_all: bool,
        rearm_ids: Vec<String>,
    ) {
        if self.triggers_armed {
            self.session.set_triggers_with_rearm(
                self.auto_triggers.clone(),
                rearm_all,
                rearm_ids,
            );
        } else {
            self.session
                .set_triggers_with_rearm(Vec::new(), rearm_all, rearm_ids);
        }
    }

    pub(super) fn on_trigger_fired(&mut self, hit: TriggerHitEvent, cx: &mut Context<Self>) {
        *self
            .trigger_hit_counts
            .entry(hit.trigger_id.clone())
            .or_insert(0) += 1;
        if hit.disarmed_one_shot {
            self.trigger_disarmed_oneshots.insert(hit.trigger_id);
        }

        let name = hit.trigger_name;
        let matched = hit.matched_line;
        match hit.action {
            TriggerAction::Reply => {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("自动触发“{name}”已回复")),
                    Language::En => SharedString::from(format!("Trigger \"{name}\" auto-replied")),
                };
            }
            TriggerAction::Alert => {
                let msg = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("触发告警 [{name}]: {matched}")),
                    Language::En => SharedString::from(format!("Trigger Alert [{name}]: {matched}")),
                };
                self.status_message = msg.clone();
                self.trigger_alert_banner = Some(msg);
            }
            TriggerAction::StopAndAlert => {
                self.stop_tx_repeat(false, cx);
                self.stop_command_sequence(false, cx);
                if self
                    .session
                    .transfer()
                    .is_some_and(|t| t.protocol.is_raw() && t.phase.is_running())
                {
                    self.session.cancel_transfer();
                }
                let msg = match i18n::lang(cx) {
                    Language::Zh => {
                        SharedString::from(format!("触发告警并停止发送 [{name}]: {matched}"))
                    }
                    Language::En => {
                        SharedString::from(format!("Trigger Alert (TX stopped) [{name}]: {matched}"))
                    }
                };
                self.status_message = msg.clone();
                self.trigger_alert_banner = Some(msg);
            }
        }
    }

    pub(crate) fn dismiss_trigger_alert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.trigger_alert_banner = None;
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn open_triggers_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quick_commands_open = true;
        self.set_qc_active_tab(QuickCommandsTab::Triggers, window, cx);
    }

    pub(crate) fn toggle_triggers_armed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.triggers_armed = !self.triggers_armed;
        self.sync_triggers_to_session();
        self.status_message = match (i18n::lang(cx), self.triggers_armed) {
            (Language::Zh, true) => SharedString::new_static("自动触发器已启用"),
            (Language::Zh, false) => SharedString::new_static("自动触发器已暂停"),
            (Language::En, true) => SharedString::new_static("Auto-triggers armed"),
            (Language::En, false) => SharedString::new_static("Auto-triggers paused"),
        };
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn rearm_oneshot_triggers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.trigger_disarmed_oneshots.clear();
        self.sync_triggers_to_session_rearm(true, Vec::new());
        self.status_message = match i18n::lang(cx) {
            Language::Zh => SharedString::new_static("已重置所有单次 (1×) 触发规则"),
            Language::En => SharedString::new_static("Re-armed all one-shot (1×) triggers"),
        };
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn reset_trigger_hit_counts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.trigger_hit_counts.clear();
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn begin_add_trigger(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quick_commands_open = true;
        self.qc_active_tab = QuickCommandsTab::Triggers;
        self.qc_editor_open = false;
        self.seq_editor_open = false;
        self.trg_editor_open = true;
        self.trg_editing_id = None;
        self.trg_editor_regex = false;
        self.trg_editor_case = false;
        self.trg_editor_one_shot = false;
        self.trg_editor_action = TriggerAction::Reply;
        self.trg_editor_hex = false;
        self.trg_editor_eol = LineEnding::CrLf;
        self.trg_editor_error = None;
        let t = i18n::t(cx);
        self.trg_name_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        self.trg_pattern_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        self.trg_reply_input.update(cx, |input, cx| {
            input.set_placeholder(t.trg_reply_ascii_ph, window, cx);
            input.set_value("", window, cx);
        });
        self.trg_delay_input.update(cx, |input, cx| {
            input.set_value(DEFAULT_TRG_DELAY_MS, window, cx);
        });
        self.trg_cooldown_input.update(cx, |input, cx| {
            input.set_value(DEFAULT_TRG_COOLDOWN_MS, window, cx);
        });
        cx.defer_in(window, |this, window, cx| {
            if this.trg_editor_open {
                this.trg_pattern_input.focus_handle(cx).focus(window, cx);
            }
        });
        cx.notify();
    }

    pub(crate) fn begin_edit_trigger(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(trig) = self.auto_triggers.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        self.quick_commands_open = true;
        self.qc_active_tab = QuickCommandsTab::Triggers;
        self.qc_editor_open = false;
        self.seq_editor_open = false;
        self.trg_editor_open = true;
        self.trg_editing_id = Some(trig.id);
        self.trg_editor_regex = trig.use_regex;
        self.trg_editor_case = trig.case_sensitive;
        self.trg_editor_one_shot = trig.one_shot;
        self.trg_editor_action = trig.action;
        self.trg_editor_hex = trig.reply_hex;
        self.trg_editor_eol = trig.reply_line_ending.into();
        self.trg_editor_error = None;
        let t = i18n::t(cx);
        let reply_ph = if self.trg_editor_hex {
            t.trg_reply_hex_ph
        } else {
            t.trg_reply_ascii_ph
        };
        self.trg_name_input.update(cx, |input, cx| {
            input.set_value(trig.name, window, cx);
        });
        self.trg_pattern_input.update(cx, |input, cx| {
            input.set_value(trig.pattern, window, cx);
        });
        self.trg_reply_input.update(cx, |input, cx| {
            input.set_placeholder(reply_ph, window, cx);
            input.set_value(trig.reply_payload, window, cx);
        });
        self.trg_delay_input.update(cx, |input, cx| {
            input.set_value(trig.delay_ms.to_string(), window, cx);
        });
        self.trg_cooldown_input.update(cx, |input, cx| {
            input.set_value(trig.cooldown_ms.to_string(), window, cx);
        });
        cx.defer_in(window, |this, window, cx| {
            if this.trg_editor_open {
                this.trg_pattern_input.focus_handle(cx).focus(window, cx);
            }
        });
        cx.notify();
    }

    pub(crate) fn cancel_trigger_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.trg_editor_open = false;
        self.trg_editing_id = None;
        self.trg_editor_error = None;
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn toggle_trg_editor_case(&mut self, cx: &mut Context<Self>) {
        self.trg_editor_case = !self.trg_editor_case;
        cx.notify();
    }

    pub(crate) fn toggle_trg_editor_regex(&mut self, cx: &mut Context<Self>) {
        self.trg_editor_regex = !self.trg_editor_regex;
        self.trg_editor_error = None;
        cx.notify();
    }

    pub(crate) fn toggle_trg_editor_one_shot(&mut self, cx: &mut Context<Self>) {
        self.trg_editor_one_shot = !self.trg_editor_one_shot;
        cx.notify();
    }

    pub(crate) fn cycle_trg_editor_action(&mut self, cx: &mut Context<Self>) {
        self.trg_editor_action = self.trg_editor_action.cycle();
        self.trg_editor_error = None;
        cx.notify();
    }

    pub(crate) fn toggle_trg_editor_hex(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.trg_editor_hex = !self.trg_editor_hex;
        self.trg_editor_error = None;
        let t = i18n::t(cx);
        let ph = if self.trg_editor_hex {
            t.trg_reply_hex_ph
        } else {
            t.trg_reply_ascii_ph
        };
        self.trg_reply_input.update(cx, |input, cx| {
            input.set_placeholder(ph, window, cx);
        });
        cx.notify();
    }

    pub(crate) fn cycle_trg_editor_eol(&mut self, cx: &mut Context<Self>) {
        self.trg_editor_eol = self.trg_editor_eol.cycle();
        cx.notify();
    }

    pub(crate) fn commit_trigger_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.trg_name_input.read(cx).value().trim().to_owned();
        let pattern = self.trg_pattern_input.read(cx).value().to_string();
        if pattern.trim().is_empty() {
            self.trg_editor_error = Some(match i18n::lang(cx) {
                Language::Zh => SharedString::new_static("匹配关键词 / 正则不能为空"),
                Language::En => SharedString::new_static("Match pattern cannot be empty"),
            });
            cx.notify();
            return;
        }
        if self.trg_editor_regex
            && let Err(err) = regex::Regex::new(&pattern)
        {
            self.trg_editor_error = Some(match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!("正则表达式无效: {err}")),
                Language::En => SharedString::from(format!("Invalid regex: {err}")),
            });
            cx.notify();
            return;
        }

        let reply_payload = self.trg_reply_input.read(cx).value().to_string();
        if self.trg_editor_action == TriggerAction::Reply {
            if self.trg_editor_hex {
                if let Err(err) = parse_hex_bytes(&reply_payload) {
                    self.trg_editor_error = Some(match i18n::lang(cx) {
                        Language::Zh => SharedString::from(format!("回复 HEX 格式错误: {err}")),
                        Language::En => SharedString::from(format!("Invalid reply HEX: {err}")),
                    });
                    cx.notify();
                    return;
                }
            } else if reply_payload.is_empty() && self.trg_editor_eol == LineEnding::None {
                self.trg_editor_error = Some(match i18n::lang(cx) {
                    Language::Zh => SharedString::new_static("自动回复内容不能为空（行尾符为 None）"),
                    Language::En => {
                        SharedString::new_static("Reply cannot be empty when line ending is None")
                    }
                });
                cx.notify();
                return;
            }
        }

        let delay_raw = self.trg_delay_input.read(cx).value().to_string();
        let Some(delay_ms) = parse_bounded_ms(&delay_raw, MAX_TRIGGER_DELAY_MS) else {
            self.trg_editor_error = Some(match i18n::lang(cx) {
                Language::Zh => {
                    SharedString::from(format!("延时需为 0–{MAX_TRIGGER_DELAY_MS} ms 整数"))
                }
                Language::En => {
                    SharedString::from(format!("Delay must be 0–{MAX_TRIGGER_DELAY_MS} ms"))
                }
            });
            cx.notify();
            return;
        };

        let cooldown_raw = self.trg_cooldown_input.read(cx).value().to_string();
        let Some(cooldown_ms) = parse_bounded_ms(&cooldown_raw, MAX_TRIGGER_COOLDOWN_MS) else {
            self.trg_editor_error = Some(match i18n::lang(cx) {
                Language::Zh => {
                    SharedString::from(format!("冷却时间需为 0–{MAX_TRIGGER_COOLDOWN_MS} ms 整数"))
                }
                Language::En => {
                    SharedString::from(format!("Cooldown must be 0–{MAX_TRIGGER_COOLDOWN_MS} ms"))
                }
            });
            cx.notify();
            return;
        };

        let existing_enabled = self
            .trg_editing_id
            .as_deref()
            .and_then(|id| self.auto_triggers.iter().find(|t| t.id == id))
            .is_none_or(|t| t.enabled);

        let trig = AutoTrigger {
            id: self.trg_editing_id.clone().unwrap_or_default(),
            name,
            enabled: existing_enabled,
            pattern,
            use_regex: self.trg_editor_regex,
            case_sensitive: self.trg_editor_case,
            action: self.trg_editor_action,
            reply_payload,
            reply_hex: self.trg_editor_hex,
            reply_line_ending: SavedLineEnding::from(self.trg_editor_eol),
            delay_ms,
            cooldown_ms,
            one_shot: self.trg_editor_one_shot,
        };
        let label = trig.display_name().to_owned();
        let edited_id = trig.id.clone();
        let cleared_one_shot = !trig.one_shot;

        config_store::update(cx, |cfg| {
            cfg.upsert_auto_trigger(trig);
        });
        self.auto_triggers = config_store::read(cx).auto_triggers;
        self.synced_config_rev = config_store::revision(cx);
        let rearm_ids = if cleared_one_shot && !edited_id.is_empty() {
            self.trigger_disarmed_oneshots.remove(&edited_id);
            vec![edited_id]
        } else {
            Vec::new()
        };
        self.sync_triggers_to_session_rearm(false, rearm_ids);
        self.trg_editor_open = false;
        self.trg_editing_id = None;
        self.trg_editor_error = None;
        self.status_message = match i18n::lang(cx) {
            Language::Zh => SharedString::from(format!("已保存触发规则“{label}”")),
            Language::En => SharedString::from(format!("Saved trigger rule \"{label}\"")),
        };
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn toggle_auto_trigger_enabled(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(next_enabled) = self
            .auto_triggers
            .iter()
            .find(|t| t.id == id)
            .map(|t| !t.enabled)
        else {
            return;
        };
        let id_owned = id.to_owned();
        config_store::update(cx, |cfg| {
            cfg.set_auto_trigger_enabled(&id_owned, next_enabled);
        });
        self.auto_triggers = config_store::read(cx).auto_triggers;
        self.synced_config_rev = config_store::revision(cx);
        let rearm_ids = if next_enabled {
            self.trigger_disarmed_oneshots.remove(id);
            vec![id.to_owned()]
        } else {
            Vec::new()
        };
        self.sync_triggers_to_session_rearm(false, rearm_ids);
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn delete_auto_trigger(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let removed_name = self
            .auto_triggers
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.display_name().to_owned());
        let id_owned = id.to_owned();
        config_store::update(cx, |cfg| {
            cfg.remove_auto_trigger(&id_owned);
        });
        self.auto_triggers = config_store::read(cx).auto_triggers;
        self.synced_config_rev = config_store::revision(cx);
        self.trigger_hit_counts.remove(id);
        self.trigger_disarmed_oneshots.remove(id);
        if self.trg_editing_id.as_deref() == Some(id) {
            self.trg_editor_open = false;
            self.trg_editing_id = None;
            self.trg_editor_error = None;
        }
        self.sync_triggers_to_session();
        if let Some(name) = removed_name {
            self.status_message = match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!("已删除触发规则“{name}”")),
                Language::En => SharedString::from(format!("Deleted trigger rule \"{name}\"")),
            };
        }
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

}
