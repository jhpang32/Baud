use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    scroll::ScrollableElement as _,
    select::Select,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, KeyBinding, MouseButton,
    ParentElement as _, SharedString, Styled as _, black, div, px, relative, rems,
};

gpui_kit::actions!(baud_help_modal, [ModalSwitchTab, ModalClose]);

/// Register modal-scoped keybindings so `Tab`, `Shift+Tab`, `Esc`, and `F1` take precedence
/// over `gpui_base::Root`'s global focus-traversal / cancel bindings while the modal is open.
pub fn init_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", ModalSwitchTab, Some("BaudHelpModal")),
        KeyBinding::new("shift-tab", ModalSwitchTab, Some("BaudHelpModal")),
        KeyBinding::new("escape", ModalClose, Some("BaudHelpModal")),
        KeyBinding::new("f1", ModalClose, Some("BaudHelpModal")),
    ]);
}

use crate::core::config::{
    DEFAULT_FONT_SIZE, LOG_ROTATE_PRESETS_MB, MAX_FONT_SIZE, MIN_FONT_SIZE,
};
use crate::core::session::default_log_dir;
use crate::core::updater::CURRENT_VERSION;
use crate::ui::config_store;
use crate::ui::fonts;
use crate::ui::i18n::{self, Language};
use crate::ui::toolbar::render_kbd_chip;
use crate::ui::workspace::{BaudWorkspace, UpdateUiState};

/// Active tab inside the built-in Shortcuts & Syntax / Preferences modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelpPrefsTab {
    Cheatsheet,
    Preferences,
}

/// Platform primary modifier symbol (`⌘` on macOS, `Ctrl` on Windows/Linux).
#[cfg(target_os = "macos")]
const MOD_KEY: &str = "⌘";
#[cfg(not(target_os = "macos"))]
const MOD_KEY: &str = "Ctrl";

#[cfg(target_os = "macos")]
const ALT_KEY: &str = "⌥";
#[cfg(not(target_os = "macos"))]
const ALT_KEY: &str = "Alt";

/// Render the centered lightweight Shortcuts & Syntax / Preferences modal overlay.
pub(crate) fn render_help_prefs_modal(
    workspace: &BaudWorkspace,
    active_tab: HelpPrefsTab,
    cx: &mut Context<BaudWorkspace>,
) -> impl IntoElement {
    let lang = i18n::lang(cx);
    let zh = lang == Language::Zh;

    let title = if zh {
        "速查手册与偏好设置"
    } else {
        "Shortcuts, Syntax & Preferences"
    };
    let cheatsheet_tab_label = if zh { "快捷键与语法" } else { "Shortcuts & Syntax" };
    let prefs_tab_label = if zh { "偏好设置" } else { "Preferences" };
    let close_label = if zh { "关闭" } else { "Close" };
    let version_footer = format!("Baud v{}", env!("CARGO_PKG_VERSION"));

    let tab_cheatsheet_btn = if active_tab == HelpPrefsTab::Cheatsheet {
        Button::new("help-modal-tab-cheatsheet")
            .xsmall()
            .primary()
            .icon(IconName::BookOpen)
            .label(cheatsheet_tab_label)
    } else {
        Button::new("help-modal-tab-cheatsheet")
            .xsmall()
            .ghost()
            .icon(IconName::BookOpen)
            .label(cheatsheet_tab_label)
    }
    .on_click(cx.listener(|this, _, window, cx| {
        this.set_help_prefs_tab(HelpPrefsTab::Cheatsheet, window, cx);
    }));

    let tab_prefs_btn = if active_tab == HelpPrefsTab::Preferences {
        Button::new("help-modal-tab-prefs")
            .xsmall()
            .primary()
            .icon(IconName::Settings)
            .label(prefs_tab_label)
    } else {
        Button::new("help-modal-tab-prefs")
            .xsmall()
            .ghost()
            .icon(IconName::Settings)
            .label(prefs_tab_label)
    }
    .on_click(cx.listener(|this, _, window, cx| {
        this.set_help_prefs_tab(HelpPrefsTab::Preferences, window, cx);
    }));

    let body: AnyElement = match active_tab {
        HelpPrefsTab::Cheatsheet => render_cheatsheet_body(zh, cx),
        HelpPrefsTab::Preferences => render_preferences_body(workspace, zh, cx),
    };
    let theme = cx.theme();
    let is_dark = theme.is_dark();
    let backdrop_alpha = if is_dark { 0.56 } else { 0.34 };

    div()
        .id("baud-help-prefs-backdrop")
        .key_context("BaudHelpModal")
        .occlude()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(black().opacity(backdrop_alpha))
        .track_focus(workspace.help_prefs_focus_handle())
        .on_action(cx.listener(|this, _: &ModalSwitchTab, window, cx| {
            this.switch_help_prefs_tab(window, cx);
        }))
        .on_action(cx.listener(|this, _: &ModalClose, window, cx| {
            this.close_help_prefs_modal(window, cx);
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.close_help_prefs_modal(window, cx);
            }),
        )
        .child(
            v_flex()
                .id("baud-help-prefs-dialog")
                .w(px(740.))
                .max_w(px(780.))
                .h(px(550.))
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .border_1()
                .border_color(theme.border)
                .rounded(theme.radius_lg)
                .shadow_lg()
                .overflow_hidden()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.focus_help_prefs_modal(window, cx);
                    }),
                )
                // Header
                .child(
                    h_flex()
                        .w_full()
                        .px_4()
                        .py_2p5()
                        .gap_2()
                        .items_center()
                        .border_b_1()
                        .border_color(theme.border)
                        .bg(theme.title_bar)
                        .child(
                            div()
                                .text_sm()
                                .font_semibold()
                                .text_color(theme.foreground)
                                .child(title),
                        )
                        .child(div().flex_1())
                        .child(tab_cheatsheet_btn)
                        .child(tab_prefs_btn)
                        .child(
                            Button::new("help-modal-close-icon")
                                .xsmall()
                                .ghost()
                                .icon(IconName::Close)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_help_prefs_modal(window, cx);
                                })),
                        ),
                )
                // Scrollable Body
                .child(
                    div()
                        .id("baud-help-prefs-scroll")
                        .flex_1()
                        .w_full()
                        .min_w_0()
                        .min_h_0()
                        .overflow_y_scrollbar()
                        .p_4()
                        .child(body),
                )
                // Footer
                .child(
                    h_flex()
                        .w_full()
                        .px_4()
                        .py_2()
                        .gap_2()
                        .items_center()
                        .border_t_1()
                        .border_color(theme.border)
                        .bg(theme.title_bar)
                        .child(
                            div()
                                .text_xs()
                                .font_family(theme.mono_font_family.clone())
                                .text_color(theme.muted_foreground)
                                .child(version_footer),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("·")
                                .child(render_kbd_chip("Tab", cx))
                                .child(if zh { "切换分页" } else { "Switch tab" })
                                .child("·")
                                .child(render_kbd_chip("Esc", cx))
                                .child(if zh { "关闭" } else { "Close" }),
                        )
                        .child(div().flex_1())
                        .child(
                            Button::new("help-modal-close-btn")
                                .xsmall()
                                .secondary()
                                .label(close_label)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_help_prefs_modal(window, cx);
                                })),
                        ),
                ),
        )
}

fn render_section_card(title: &'static str, rows: Vec<AnyElement>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let mut card = v_flex()
        .w_full()
        .min_w_0()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .bg(theme.secondary.opacity(0.32))
        .overflow_hidden()
        .child(
            div()
                .w_full()
                .px_3()
                .py_1p5()
                .bg(theme.secondary.opacity(0.55))
                .border_b_1()
                .border_color(theme.border)
                .text_xs()
                .font_semibold()
                .text_color(theme.foreground)
                .child(title),
        );

    let mut body = v_flex().w_full().min_w_0().px_3().py_2().gap_2();
    for row in rows {
        body = body.child(row);
    }
    card = card.child(body);
    card.into_any_element()
}

fn render_shortcut_row(keys: &[&str], desc: &str, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let mut key_group = h_flex()
        .w(px(195.))
        .flex_shrink_0()
        .gap_1()
        .items_center()
        .flex_wrap();
    for &k in keys {
        key_group = key_group.child(render_kbd_chip(SharedString::from(k.to_owned()), cx));
    }

    h_flex()
        .w_full()
        .min_w_0()
        .gap_2()
        .items_start()
        .child(key_group)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .whitespace_normal()
                .pt(px(1.))
                .text_xs()
                .line_height(rems(1.35))
                .text_color(theme.muted_foreground)
                .child(SharedString::from(desc.to_owned())),
        )
        .into_any_element()
}

fn render_syntax_row(code: &str, desc: &str, cx: &App) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .min_w_0()
        .gap_2()
        .items_start()
        .child(
            h_flex()
                .w(px(195.))
                .flex_shrink_0()
                .items_center()
                .child(
                    div()
                        .px_1p5()
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(theme.info.opacity(0.14))
                        .border_1()
                        .border_color(theme.info.opacity(0.32))
                        .font_family(theme.mono_font_family.clone())
                        .text_xs()
                        .text_color(theme.info)
                        .child(SharedString::from(code.to_owned())),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .whitespace_normal()
                .pt(px(1.))
                .text_xs()
                .line_height(rems(1.35))
                .text_color(theme.muted_foreground)
                .child(SharedString::from(desc.to_owned())),
        )
        .into_any_element()
}

fn render_cheatsheet_body(zh: bool, cx: &App) -> AnyElement {
    let mod_t = format!("{MOD_KEY}+T");
    let mod_o = format!("{MOD_KEY}+O");
    let mod_w = format!("{MOD_KEY}+W");
    let mod_f = format!("{MOD_KEY}+F");
    let mod_g = format!("{MOD_KEY}+G");
    let mod_m = "Ctrl+M";
    let mod_sm = format!("{MOD_KEY}+Shift+M");
    let mod_tick = "Ctrl+`";
    let mod_qc = format!("{MOD_KEY}+Shift+K");
    let mod_bcast = format!("{MOD_KEY}+Shift+B");
    let mod_zoom = format!("{MOD_KEY}+= / - / 0");
    let mod_prefs = format!("{MOD_KEY}+,");
    let alt_f = format!("{ALT_KEY}+F");
    let alt_sf = format!("{ALT_KEY}+Shift+F");
    #[cfg(target_os = "macos")]
    let term_search = "⌘+F";
    #[cfg(not(target_os = "macos"))]
    let term_search = "Ctrl+Shift+F";
    #[cfg(target_os = "macos")]
    let term_copy_paste = "⌘+C / ⌘+V";
    #[cfg(not(target_os = "macos"))]
    let term_copy_paste = "Ctrl+Shift+C / V";

    let general_rows = vec![
        render_shortcut_row(
            &[&mod_t, &mod_w],
            if zh {
                "新建串口标签页 / 关闭当前标签页"
            } else {
                "New session tab / Close active tab"
            },
            cx,
        ),
        render_shortcut_row(
            &[&mod_o],
            if zh {
                "离线打开历史 .log 文件（只读查看，亦支持直接将文件拖入窗口或命令行传参）"
            } else {
                "Open historical .log file read-only (also supports drag & drop or CLI paths)"
            },
            cx,
        ),
        render_shortcut_row(
            &[mod_tick, &mod_qc],
            if zh {
                "展开或收起底部 TX 发送栏 / 右侧快捷命令抽屉"
            } else {
                "Toggle bottom TX send bar / right Quick Commands drawer"
            },
            cx,
        ),
        render_shortcut_row(
            &[&mod_bcast],
            if zh {
                "开关多标签广播发送（支持同步发送栏、定时循环、Break、快捷命令与终端输入）"
            } else {
                "Toggle Multi-Tab Broadcast TX (TX bar, Loop, Break, Quick Cmds & Terminal input)"
            },
            cx,
        ),
        render_shortcut_row(
            &[&mod_zoom],
            if zh {
                if cfg!(target_os = "macos") {
                    "放大 / 缩小 / 重置等宽字号（也支持按住 ⌘ + 滚轮）"
                } else {
                    "放大 / 缩小 / 重置等宽字号（也支持按住 Ctrl + 滚轮）"
                }
            } else if cfg!(target_os = "macos") {
                "Zoom in / out / reset monospace font (also ⌘ + Scroll)"
            } else {
                "Zoom in / out / reset monospace font (also Ctrl + Scroll)"
            },
            cx,
        ),
        render_shortcut_row(
            &["F1", &mod_prefs],
            if zh {
                "打开速查手册 / 偏好设置弹窗"
            } else {
                "Open Shortcuts & Syntax / Preferences modal"
            },
            cx,
        ),
    ];

    let log_rows = vec![
        render_shortcut_row(
            &["/", "?", &mod_f],
            if zh {
                "正向/反向正则搜索（输入时自动暂停滚屏），Enter 确认，n / N 跳转匹配"
            } else {
                "Forward/backward regex search (pauses follow), Enter to confirm, n / N to step"
            },
            cx,
        ),
        render_shortcut_row(
            &[&alt_f, &alt_sf],
            if zh {
                "过滤视图 / 排除视图"
            } else {
                "Filter View / Exclude View"
            },
            cx,
        ),
        render_shortcut_row(
            &[mod_m, &mod_sm],
            if zh {
                "插入快速时间线标记 / 插入带自定义备注的标记（离线亦可打标）"
            } else {
                "Insert quick timeline marker / annotated marker (works offline too)"
            },
            cx,
        ),
        render_shortcut_row(
            &["[", "]"],
            if zh {
                "跳转到上一个 / 下一个时间线标记"
            } else {
                "Jump to previous / next timeline marker"
            },
            cx,
        ),
        render_shortcut_row(
            &["v", "gg", "G", "Esc"],
            if zh {
                "Vim 块选行 / 跳到顶部 / 跳到底部 / 退出搜索、过滤或选择"
            } else {
                "Vim visual select / top / bottom / exit search, filter, or selection"
            },
            cx,
        ),
    ];

    let hex_rows = vec![
        render_shortcut_row(
            &[&mod_f, "/"],
            if zh {
                "打开 HEX 字节 / ASCII 搜索（n / N 跳转命中字节）"
            } else {
                "Open HEX byte / ASCII search (n / N to step matched bytes)"
            },
            cx,
        ),
        render_syntax_row(
            "AA ?? 55",
            if zh {
                "HEX 通配符搜索：?? 匹配任意单字节（支持空格、逗号、0x 前缀）"
            } else {
                "HEX wildcard search: ?? matches any single byte (spaces, commas, 0x allowed)"
            },
            cx,
        ),
        render_shortcut_row(
            &[&mod_g],
            if zh {
                "聚焦偏移量跳转框，支持以下 4 种偏移语法："
            } else {
                "Focus offset jump input (supports 4 offset syntaxes below):"
            },
            cx,
        ),
        render_syntax_row(
            "0x100  /  100",
            if zh {
                "十六进制绝对字节偏移（默认按十六进制解析）"
            } else {
                "Hexadecimal absolute byte offset (default radix)"
            },
            cx,
        ),
        render_syntax_row(
            "#256",
            if zh {
                "十进制绝对字节偏移（# 前缀）"
            } else {
                "Decimal absolute byte offset (# prefix)"
            },
            cx,
        ),
        render_syntax_row(
            "50%",
            if zh {
                "按已接收总字节数的百分比跳转"
            } else {
                "Jump by percentage of total received wire bytes"
            },
            cx,
        ),
        render_syntax_row(
            "+0x20  /  -16",
            if zh {
                "相对当前顶部偏移向前/向后跳转（支持 0x 或十进制）"
            } else {
                "Relative offset jump from current top row (+ / -)"
            },
            cx,
        ),
    ];

    let term_tips_rows = vec![
        render_shortcut_row(
            &[term_search, &mod_sm],
            if zh {
                "终端历史搜索 / 终端内打标（Ctrl+F / Ctrl+C / Tab 完整透传远端 shell）"
            } else {
                "Terminal scrollback search / marker (Ctrl+F, Ctrl+C, Tab pass straight to remote)"
            },
            cx,
        ),
        render_shortcut_row(
            &[term_copy_paste],
            if zh {
                "复制终端选区或当前屏幕 / 自动流控分片粘贴剪贴板（防三线串口丢字）"
            } else {
                "Copy terminal selection or screen / paced FIFO-safe clipboard paste"
            },
            cx,
        ),
        render_syntax_row(
            "rz  /  sz",
            if zh {
                "远端输入 rz / sz 自动弹窗触发 ZMODEM 传文件；rb / rx 在工具栏「传文件」启动"
            } else {
                "Remote rz / sz auto-prompts ZMODEM transfer; use Transfer menu for YMODEM/XMODEM"
            },
            cx,
        ),
        render_syntax_row(
            "HEX + CRC",
            if zh {
                "TX 切到 HEX 模式后，右侧可选 Modbus / CCITT / Sum8 / XOR8 / CRC32 并实时预览 + XX XX"
            } else {
                "In TX HEX mode, pick Modbus / CCITT / Sum8 / XOR8 / CRC32 with live + XX XX preview"
            },
            cx,
        ),
        render_syntax_row(
            if zh { "右键 / 拖拽技巧" } else { "Mouse & Right-Click" },
            if zh {
                "右键标签页改备注；右键自定义波特率可删除；拖拽标签到边缘分屏（自动记忆）"
            } else {
                "Right-click tab for note; right-click custom baud to delete; drag tabs to split"
            },
            cx,
        ),
    ];

    v_flex()
        .w_full()
        .min_w_0()
        .gap_3()
        .child(render_section_card(
            if zh { "工作区与通用" } else { "Workspace & General" },
            general_rows,
            cx,
        ))
        .child(render_section_card(
            if zh { "日志视图 (Log View)" } else { "Log View" },
            log_rows,
            cx,
        ))
        .child(render_section_card(
            if zh {
                "HEX 接收视图与偏移/通配符语法"
            } else {
                "HEX View, Wildcards & Offset Jump Syntax"
            },
            hex_rows,
            cx,
        ))
        .child(render_section_card(
            if zh {
                "终端、文件传输与进阶技巧"
            } else {
                "Terminal, File Transfer & Pro Tips"
            },
            term_tips_rows,
            cx,
        ))
        .into_any_element()
}

fn render_pref_row(
    label: &'static str,
    hint: impl Into<SharedString>,
    control: AnyElement,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .min_w_0()
        .gap_3()
        .py_1()
        .items_center()
        .justify_between()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .text_xs()
                        .font_medium()
                        .text_color(theme.foreground)
                        .child(label),
                )
                .child(
                    div()
                        .min_w_0()
                        .whitespace_normal()
                        .text_xs()
                        .line_height(rems(1.3))
                        .text_color(theme.muted_foreground)
                        .child(hint.into()),
                ),
        )
        .child(control)
        .into_any_element()
}

fn render_preferences_body(
    workspace: &BaudWorkspace,
    zh: bool,
    cx: &mut Context<BaudWorkspace>,
) -> AnyElement {
    let theme = cx.theme();
    let is_dark = theme.is_dark();
    let lang = i18n::lang(cx);
    let cfg = config_store::read(cx);
    let font_size = cfg.font_size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
    let has_ui_font_override = cfg
        .ui_font_family
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let has_mono_font_override = cfg
        .mono_font_family
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let has_term_font_override = cfg
        .terminal_font_family
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let active_term_font = fonts::terminal_font_family(cx);
    let has_custom_log_dir = cfg
        .log_dir
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let effective_log_dir = cfg
        .log_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_owned())
        .unwrap_or_else(|| {
            let def = default_log_dir();
            if zh {
                format!("默认 ({})", def.display())
            } else {
                format!("Default ({})", def.display())
            }
        });
    let rotate_mb = cfg.log_rotate_mb;
    let auto_check_updates = cfg.auto_check_updates;
    let config_file_display = config_store::config_path(cx).display().to_string();

    // 1. Appearance (Language, Theme, Font Size)
    let lang_controls = h_flex()
        .gap_1()
        .flex_shrink_0()
        .child(
            if lang == Language::En {
                Button::new("pref-lang-en").xsmall().primary().label("English")
            } else {
                Button::new("pref-lang-en").xsmall().ghost().label("English")
            }
            .on_click(cx.listener(|this, _, window, cx| {
                this.set_language(Language::En, window, cx);
            })),
        )
        .child(
            if lang == Language::Zh {
                Button::new("pref-lang-zh").xsmall().primary().label("简体中文")
            } else {
                Button::new("pref-lang-zh").xsmall().ghost().label("简体中文")
            }
            .on_click(cx.listener(|this, _, window, cx| {
                this.set_language(Language::Zh, window, cx);
            })),
        )
        .into_any_element();

    let theme_controls = h_flex()
        .gap_1()
        .flex_shrink_0()
        .child(
            if is_dark {
                Button::new("pref-theme-dark")
                    .xsmall()
                    .primary()
                    .icon(IconName::Moon)
                    .label(if zh { "深色" } else { "Dark" })
            } else {
                Button::new("pref-theme-dark")
                    .xsmall()
                    .ghost()
                    .icon(IconName::Moon)
                    .label(if zh { "深色" } else { "Dark" })
            }
            .on_click(cx.listener(|this, _, window, cx| {
                this.set_theme_dark(true, window, cx);
            })),
        )
        .child(
            if !is_dark {
                Button::new("pref-theme-light")
                    .xsmall()
                    .primary()
                    .icon(IconName::Sun)
                    .label(if zh { "浅色" } else { "Light" })
            } else {
                Button::new("pref-theme-light")
                    .xsmall()
                    .ghost()
                    .icon(IconName::Sun)
                    .label(if zh { "浅色" } else { "Light" })
            }
            .on_click(cx.listener(|this, _, window, cx| {
                this.set_theme_dark(false, window, cx);
            })),
        )
        .into_any_element();

    let font_controls = h_flex()
        .gap_1()
        .items_center()
        .flex_shrink_0()
        .child(
            Button::new("pref-font-dec")
                .xsmall()
                .ghost()
                .icon(IconName::Minus)
                .disabled(font_size <= MIN_FONT_SIZE)
                .on_click(cx.listener(|this, _, _window, cx| {
                    this.adjust_global_font_size(-1, cx);
                })),
        )
        .child(
            div()
                .w(px(46.))
                .text_center()
                .font_family(theme.mono_font_family.clone())
                .text_xs()
                .font_semibold()
                .text_color(theme.foreground)
                .child(format!("{font_size} px")),
        )
        .child(
            Button::new("pref-font-inc")
                .xsmall()
                .ghost()
                .icon(IconName::Plus)
                .disabled(font_size >= MAX_FONT_SIZE)
                .on_click(cx.listener(|this, _, _window, cx| {
                    this.adjust_global_font_size(1, cx);
                })),
        )
        .child(
            Button::new("pref-font-reset")
                .xsmall()
                .ghost()
                .label(if zh { "重置" } else { "Reset" })
                .disabled(font_size == DEFAULT_FONT_SIZE)
                .on_click(cx.listener(|this, _, _window, cx| {
                    this.set_global_font_size(DEFAULT_FONT_SIZE, cx);
                })),
        )
        .into_any_element();

    let mut appearance_rows = vec![
        render_pref_row(
            if zh { "界面语言" } else { "Language" },
            if zh {
                "立即切换中文 / 英文界面并自动记忆"
            } else {
                "Switch UI language immediately and persist"
            },
            lang_controls,
            cx,
        ),
        render_pref_row(
            if zh { "外观主题" } else { "Theme" },
            if zh {
                "同步切换工作台与 VT100 终端配色方案"
            } else {
                "Syncs workbench chrome and VT100 ANSI palettes"
            },
            theme_controls,
            cx,
        ),
        render_pref_row(
            if zh { "等宽字号" } else { "Monospace Font Size" },
            if zh {
                "全局应用于所有标签页的日志 / 终端 / HEX 视图（9–24 px）"
            } else {
                "Applied across Log, Terminal & HEX viewports (9–24 px)"
            },
            font_controls,
            cx,
        ),
    ];

    if let Some(selectors) = workspace.font_selectors() {
        let reset_label = if zh { "重置" } else { "Reset" };
        let ui_font_row = h_flex()
            .gap_1()
            .items_center()
            .flex_shrink_0()
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .child(
                div().w(px(184.)).child(
                    Select::new(&selectors.ui_font)
                        .xsmall()
                        .menu_width(px(250.))
                        .menu_max_h(px(280.)),
                ),
            )
            .child(
                Button::new("pref-ui-font-reset")
                    .xsmall()
                    .ghost()
                    .label(reset_label)
                    .disabled(!has_ui_font_override)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.set_ui_font_family(None, window, cx);
                    })),
            );

        let mono_font_row = h_flex()
            .gap_1()
            .items_center()
            .flex_shrink_0()
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .child(
                div().w(px(184.)).child(
                    Select::new(&selectors.mono_font)
                        .xsmall()
                        .menu_width(px(250.))
                        .menu_max_h(px(280.)),
                ),
            )
            .child(
                Button::new("pref-mono-font-reset")
                    .xsmall()
                    .ghost()
                    .label(reset_label)
                    .disabled(!has_mono_font_override)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.set_mono_font_family(None, window, cx);
                    })),
            );

        let term_font_row = h_flex()
            .gap_1()
            .items_center()
            .flex_shrink_0()
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .child(
                div().w(px(184.)).child(
                    Select::new(&selectors.terminal_font)
                        .xsmall()
                        .menu_width(px(250.))
                        .menu_max_h(px(280.)),
                ),
            )
            .child(
                Button::new("pref-term-font-reset")
                    .xsmall()
                    .ghost()
                    .label(reset_label)
                    .disabled(!has_term_font_override)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.set_terminal_font_family(None, window, cx);
                    })),
            );

        appearance_rows.push(render_pref_row(
            if zh { "全局界面字体" } else { "Global UI Font" },
            if zh {
                "应用于工具栏、标签页、菜单与弹窗等界面文字（支持输入搜索）"
            } else {
                "Applies to toolbars, tabs, menus, and dialogs (searchable)"
            },
            ui_font_row.into_any_element(),
            cx,
        ));
        appearance_rows.push(render_pref_row(
            if zh { "全局等宽字体" } else { "Global Monospace Font" },
            if zh {
                "应用于日志视图、HEX 视图、校验预览及默认终端"
            } else {
                "Applies to Log view, HEX view, badges, and default Terminal"
            },
            mono_font_row.into_any_element(),
            cx,
        ));
        appearance_rows.push(render_pref_row(
            if zh { "终端字体" } else { "Terminal Font" },
            if zh {
                "单独指定 VT100 终端字体，未设置时跟随全局等宽字体"
            } else {
                "Dedicated VT100 terminal font; follows Global Monospace when unset"
            },
            term_font_row.into_any_element(),
            cx,
        ));

        let preview_label = if zh {
            format!("终端预览 ({active_term_font}):")
        } else {
            format!("Terminal Preview ({active_term_font}):")
        };
        let preview_sample = if zh {
            "➜  ~/baud git:(main) ✗  \u{e0b0} \u{e725} \u{f015}  0xAA55 串口终端"
        } else {
            "➜  ~/baud git:(main) ✗  \u{e0b0} \u{e725} \u{f015}  0xAA55 Terminal"
        };
        appearance_rows.push(
            v_flex()
                .w_full()
                .min_w_0()
                .px_2p5()
                .py_2()
                .gap_1()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(preview_label),
                )
                .child(
                    div()
                        .w_full()
                        .py_0p5()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .font_family(active_term_font)
                        .text_size(px(f32::from(font_size)))
                        .line_height(px(f32::from(font_size) * 1.5))
                        .text_color(theme.foreground)
                        .child(preview_sample),
                )
                .into_any_element(),
        );
    }

    // 2. Logging & Rotation
    let mut log_dir_controls = h_flex().gap_1().flex_shrink_0().child(
        Button::new("pref-log-dir-pick")
            .xsmall()
            .secondary()
            .label(if zh { "选择目录…" } else { "Choose…" })
            .on_click(cx.listener(|this, _, window, cx| {
                this.choose_global_log_dir(window, cx);
            })),
    );
    if has_custom_log_dir {
        log_dir_controls = log_dir_controls.child(
            Button::new("pref-log-dir-reset")
                .xsmall()
                .ghost()
                .label(if zh { "恢复默认" } else { "Reset" })
                .on_click(cx.listener(|this, _, _window, cx| {
                    this.reset_global_log_dir(cx);
                })),
        );
    }
    log_dir_controls = log_dir_controls.child(
        Button::new("pref-log-dir-open")
            .xsmall()
            .ghost()
            .icon(IconName::FolderOpen)
            .on_click(cx.listener(|this, _, _window, cx| {
                this.open_global_log_dir(cx);
            })),
    );

    let mut rotate_controls = h_flex().gap_1().flex_shrink_0();
    for &mb in LOG_ROTATE_PRESETS_MB {
        let label = if mb == 0 {
            SharedString::new_static(if zh { "关闭" } else { "Off" })
        } else {
            SharedString::from(format!("{mb}M"))
        };
        let btn = if rotate_mb == mb {
            Button::new(("pref-rotate-mb", mb as usize))
                .xsmall()
                .primary()
                .label(label)
        } else {
            Button::new(("pref-rotate-mb", mb as usize))
                .xsmall()
                .ghost()
                .label(label)
        }
        .on_click(cx.listener(move |this, _, _window, cx| {
            this.set_global_log_rotate_mb(mb, cx);
        }));
        rotate_controls = rotate_controls.child(btn);
    }

    let logging_rows = vec![
        render_pref_row(
            if zh { "日志保存目录" } else { "Log Directory" },
            effective_log_dir,
            log_dir_controls.into_any_element(),
            cx,
        ),
        render_pref_row(
            if zh { "日志自动分卷" } else { "Auto Log Rotation" },
            if zh {
                "单文件达阈值时自动切割 _part002.log（默认关闭，下次连接生效）"
            } else {
                "Split into _part002.log at size limit (Off by default; applies on next connect)"
            },
            rotate_controls.into_any_element(),
            cx,
        ),
    ];

    // 3. Config & Highlight Profiles
    let files_rows = vec![
        render_pref_row(
            if zh { "配置文件 (config.toml)" } else { "Config File (config.toml)" },
            config_file_display,
            Button::new("pref-reveal-config")
                .xsmall()
                .ghost()
                .icon(IconName::FolderOpen)
                .label(if zh { "定位文件" } else { "Reveal" })
                .on_click(cx.listener(|this, _, _window, cx| {
                    this.reveal_config_file(cx);
                }))
                .into_any_element(),
            cx,
        ),
        render_pref_row(
            if zh {
                "外部高亮规则 (highlights/)"
            } else {
                "External Highlight Rules (highlights/)"
            },
            if zh {
                "编辑自定义 TOML 关键字 / 正则着色规则并热重载"
            } else {
                "Edit custom TOML keyword / regex highlight profiles with hot-reload"
            },
            Button::new("pref-open-highlights")
                .xsmall()
                .ghost()
                .icon(IconName::Palette)
                .label(if zh { "打开目录" } else { "Open Folder" })
                .on_click(cx.listener(|this, _, _window, _cx| {
                    this.open_highlights_folder();
                }))
                .into_any_element(),
            cx,
        ),
    ];

    // 4. Software Update (GitHub Releases check + SHA-256 verified in-place replacement)
    let update_card = render_software_update_card(workspace, auto_check_updates, zh, cx);

    v_flex()
        .w_full()
        .min_w_0()
        .gap_3()
        .child(render_section_card(
            if zh { "外观与字体" } else { "Appearance" },
            appearance_rows,
            cx,
        ))
        .child(render_section_card(
            if zh { "日志采集与分卷" } else { "Logging & Rotation" },
            logging_rows,
            cx,
        ))
        .child(render_section_card(
            if zh { "配置文件与扩展" } else { "Files & Extensions" },
            files_rows,
            cx,
        ))
        .child(update_card)
        .into_any_element()
}

fn format_update_size(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    const KIB: f64 = 1024.0;
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / MIB)
    } else if bytes >= 1024 {
        format!("{:.0} KiB", bytes as f64 / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn render_software_update_card(
    workspace: &BaudWorkspace,
    auto_check_updates: bool,
    zh: bool,
    cx: &mut Context<BaudWorkspace>,
) -> AnyElement {
    let theme = cx.theme();
    let state = workspace.update_state().clone();

    let (status_desc, status_color, progress_fraction, detail_banner): (
        String,
        gpui_kit::Hsla,
        Option<f32>,
        Option<String>,
    ) = match &state {
        UpdateUiState::Idle => (
            if zh {
                "从 GitHub Releases 检查更新，下载后校验 SHA-256 并就地替换当前程序".to_owned()
            } else {
                "Check GitHub Releases, verify SHA-256, and replace the binary in place".to_owned()
            },
            theme.muted_foreground,
            None,
            None,
        ),
        UpdateUiState::Checking => (
            if zh {
                "正在连接 GitHub Releases 检查新版本…".to_owned()
            } else {
                "Checking GitHub Releases for a newer version…".to_owned()
            },
            theme.info,
            None,
            None,
        ),
        UpdateUiState::UpToDate { checked_version } => (
            if zh {
                format!("当前已是最新版本（v{checked_version}）")
            } else {
                format!("You're up to date (v{checked_version})")
            },
            theme.success,
            None,
            None,
        ),
        UpdateUiState::Available(info) => {
            let size_str = if info.asset_size > 0 {
                format!(" · {}", format_update_size(info.asset_size))
            } else {
                String::new()
            };
            let desc = if zh {
                format!("发现新版本 v{}{size_str}（{}）", info.version, info.asset_name)
            } else {
                format!("Update available: v{}{size_str} ({})", info.version, info.asset_name)
            };
            let snippet = info
                .body
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with("```"))
                .take(3)
                .collect::<Vec<_>>()
                .join("\n");
            let detail = (!snippet.is_empty()).then_some(snippet);
            (desc, theme.success, None, detail)
        }
        UpdateUiState::Downloading {
            release,
            downloaded,
            total,
        } => {
            let (frac, size_text) = match total {
                Some(t) if *t > 0 => {
                    let f = (*downloaded as f64 / *t as f64).clamp(0.0, 1.0) as f32;
                    let pct = (f * 100.0).round() as u32;
                    (
                        Some(f),
                        format!(
                            "{} / {} ({pct}%)",
                            format_update_size(*downloaded),
                            format_update_size(*t)
                        ),
                    )
                }
                _ => (None, format_update_size(*downloaded)),
            };
            let desc = if zh {
                format!("正在下载 v{} · {size_text}", release.version)
            } else {
                format!("Downloading v{} · {size_text}", release.version)
            };
            (desc, theme.info, frac, None)
        }
        UpdateUiState::Verifying { release } => (
            if zh {
                format!("正在校验 v{} 的 SHA-256 哈希…", release.version)
            } else {
                format!("Verifying SHA-256 checksum for v{}…", release.version)
            },
            theme.info,
            Some(1.0),
            None,
        ),
        UpdateUiState::Installing { release } => (
            if zh {
                format!("正在解压并替换程序文件（v{}）…", release.version)
            } else {
                format!("Extracting and replacing binary in place (v{})…", release.version)
            },
            theme.info,
            Some(1.0),
            None,
        ),
        UpdateUiState::ReadyToRestart(installed) => {
            let desc = if zh {
                format!("已更新至 v{}，重启后生效", installed.version)
            } else {
                format!("Updated to v{} — restart to apply", installed.version)
            };
            let detail = Some(if zh {
                format!("已替换：{}", installed.target.display_path().display())
            } else {
                format!("Replaced: {}", installed.target.display_path().display())
            });
            (desc, theme.success, None, detail)
        }
        UpdateUiState::Error { message, .. } => (
            if zh {
                format!("更新失败：{message}")
            } else {
                format!("Update failed: {message}")
            },
            theme.danger,
            None,
            None,
        ),
    };

    let release_link_btn = Button::new("pref-update-open-release")
        .xsmall()
        .ghost()
        .label(if zh { "发布页" } else { "Releases" })
        .on_click(cx.listener(|this, _, _window, _cx| {
            this.open_update_release_page();
        }));

    let action_controls = match &state {
        UpdateUiState::Idle | UpdateUiState::UpToDate { .. } => h_flex()
            .gap_1()
            .flex_shrink_0()
            .child(
                Button::new("pref-update-check-btn")
                    .xsmall()
                    .secondary()
                    .icon(IconName::RefreshCw)
                    .label(if zh { "检查更新" } else { "Check Now" })
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.start_update_check(false, cx);
                    })),
            )
            .child(release_link_btn),
        UpdateUiState::Checking => h_flex()
            .gap_1()
            .flex_shrink_0()
            .child(
                Button::new("pref-update-checking-btn")
                    .xsmall()
                    .secondary()
                    .disabled(true)
                    .label(if zh { "检查中…" } else { "Checking…" }),
            ),
        UpdateUiState::Available(_) => h_flex()
            .gap_1()
            .flex_shrink_0()
            .child(
                Button::new("pref-update-download-btn")
                    .xsmall()
                    .primary()
                    .icon(IconName::ArrowDown)
                    .label(if zh { "下载并更新" } else { "Download & Update" })
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.start_download_and_install(cx);
                    })),
            )
            .child(release_link_btn),
        UpdateUiState::Downloading { .. } => h_flex()
            .gap_1()
            .flex_shrink_0()
            .child(
                Button::new("pref-update-cancel-btn")
                    .xsmall()
                    .secondary()
                    .icon(IconName::Close)
                    .label(if zh { "取消" } else { "Cancel" })
                    .on_click(cx.listener(|this, _, _window, _cx| {
                        this.cancel_update_download();
                    })),
            ),
        UpdateUiState::Verifying { .. } => h_flex()
            .gap_1()
            .flex_shrink_0()
            .child(
                Button::new("pref-update-verifying-btn")
                    .xsmall()
                    .secondary()
                    .disabled(true)
                    .label(if zh { "校验中…" } else { "Verifying…" }),
            ),
        UpdateUiState::Installing { .. } => h_flex()
            .gap_1()
            .flex_shrink_0()
            .child(
                Button::new("pref-update-installing-btn")
                    .xsmall()
                    .secondary()
                    .disabled(true)
                    .label(if zh { "替换中…" } else { "Installing…" }),
            ),
        UpdateUiState::ReadyToRestart(_) => h_flex()
            .gap_1()
            .flex_shrink_0()
            .child(
                Button::new("pref-update-restart-btn")
                    .xsmall()
                    .primary()
                    .icon(IconName::RefreshCw)
                    .label(if zh { "立即重启" } else { "Restart Now" })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.restart_for_update(window, cx);
                    })),
            ),
        UpdateUiState::Error {
            release, installed, ..
        } => {
            let retry_btn = if installed.is_some() {
                Button::new("pref-update-retry-restart-btn")
                    .xsmall()
                    .primary()
                    .icon(IconName::RefreshCw)
                    .label(if zh { "重试重启" } else { "Retry Restart" })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.restart_for_update(window, cx);
                    }))
            } else if release.is_some() {
                Button::new("pref-update-retry-dl-btn")
                    .xsmall()
                    .secondary()
                    .icon(IconName::RefreshCw)
                    .label(if zh { "重试下载" } else { "Retry Download" })
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.start_download_and_install(cx);
                    }))
            } else {
                Button::new("pref-update-retry-check-btn")
                    .xsmall()
                    .secondary()
                    .icon(IconName::RefreshCw)
                    .label(if zh { "重新检查" } else { "Retry" })
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.start_update_check(false, cx);
                    }))
            };
            h_flex()
                .gap_1()
                .flex_shrink_0()
                .child(retry_btn)
                .child(release_link_btn)
        }
    };

    let version_row = h_flex()
        .w_full()
        .min_w_0()
        .gap_3()
        .items_center()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .text_xs()
                        .font_medium()
                        .text_color(theme.foreground)
                        .child(if zh {
                            format!("当前版本：v{CURRENT_VERSION}")
                        } else {
                            format!("Current Version: v{CURRENT_VERSION}")
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .whitespace_normal()
                        .text_color(status_color)
                        .child(status_desc),
                ),
        )
        .child(action_controls)
        .into_any_element();

    let mut rows = vec![version_row];

    if let Some(frac) = progress_fraction {
        rows.push(
            div()
                .w_full()
                .h(px(6.))
                .rounded_full()
                .bg(theme.border.opacity(0.65))
                .overflow_hidden()
                .child(div().h_full().w(relative(frac)).rounded_full().bg(theme.info))
                .into_any_element(),
        );
    }

    if let Some(detail) = detail_banner {
        rows.push(
            div()
                .w_full()
                .min_w_0()
                .px_2p5()
                .py_1p5()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .font_family(theme.mono_font_family.clone())
                .text_xs()
                .line_height(rems(1.35))
                .whitespace_normal()
                .text_color(theme.muted_foreground)
                .child(detail)
                .into_any_element(),
        );
    }

    let auto_check_controls = h_flex()
        .gap_1()
        .flex_shrink_0()
        .child(
            if auto_check_updates {
                Button::new("pref-auto-update-on")
                    .xsmall()
                    .primary()
                    .label(if zh { "开启" } else { "On" })
            } else {
                Button::new("pref-auto-update-on")
                    .xsmall()
                    .ghost()
                    .label(if zh { "开启" } else { "On" })
            }
            .on_click(cx.listener(|this, _, _window, cx| {
                this.set_auto_check_updates(true, cx);
            })),
        )
        .child(
            if !auto_check_updates {
                Button::new("pref-auto-update-off")
                    .xsmall()
                    .primary()
                    .label(if zh { "关闭" } else { "Off" })
            } else {
                Button::new("pref-auto-update-off")
                    .xsmall()
                    .ghost()
                    .label(if zh { "关闭" } else { "Off" })
            }
            .on_click(cx.listener(|this, _, _window, cx| {
                this.set_auto_check_updates(false, cx);
            })),
        )
        .into_any_element();

    rows.push(render_pref_row(
        if zh {
            "启动时自动检查更新"
        } else {
            "Check on Startup"
        },
        if zh {
            "静默检查 GitHub Releases，有新版本时在顶栏显示轻量提示（离线不报错）"
        } else {
            "Silently check GitHub Releases and show a titlebar badge when newer (silent offline)"
        },
        auto_check_controls,
        cx,
    ));

    render_section_card(if zh { "软件更新" } else { "Software Update" }, rows, cx)
}
