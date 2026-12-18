mod palettes;

use std::sync::OnceLock;

use rune::theme::srgb_decode;
use rune::{Color, El, Icon, TextStyle, row, text};
use rune_kit::syntax::{Syntax, SyntaxTheme};
use rune_kit::{Kit, PaletteSeed, Spinner, StateColors, SwitchLook};

use crate::config::ThemeId;
use palettes::ThemeSpec;

/// Converts a 0xRRGGBB sRGB integer to linear Rune color.
fn rgb(hex: u32) -> Color {
    let r = srgb_decode(((hex >> 16) & 0xff) as f32 / 255.0);
    let g = srgb_decode(((hex >> 8) & 0xff) as f32 / 255.0);
    let b = srgb_decode((hex & 0xff) as f32 / 255.0);
    Color { r, g, b, a: 1.0 }
}

pub fn parse_hex(s: &str) -> Color {
    let clean = s.trim().trim_start_matches('#');
    u32::from_str_radix(clean, 16)
        .map(rgb)
        .unwrap_or_else(|_| rgb(0x38bdf8))
}

pub struct Theme {
    pub kit: Kit,
    pub titlebar: Color,
    pub tab_active: Color,
    pub tab_hover: Color,
    pub toolbar: Color,
    pub panel: Color,
    pub canvas: Color,
    pub inset: Color,
    pub elevated: Color,
    pub border: Color,
    pub border_strong: Color,
    pub control_border: Color,
    pub row_hover: Color,
    pub row_selected: Color,
    pub selection_edge: Option<Color>,
    pub branch_active_bg: Color,
    pub branch_active_fg: Color,
    pub text: Color,
    pub text_dim: Color,
    pub text_muted: Color,
    pub text_emphasis: Color,
    pub text_disabled: Color,
    pub file_path: Option<[Color; 2]>,
    pub cyan: Color,
    pub cyan_bg: Color,
    pub remote_bg: Color,
    pub remote_fg: Color,
    pub tag_bg: Color,
    pub tag_fg: Color,
    pub stash_fg: Color,
    pub accent: Color,
    pub ui_accent: Color,
    pub green: Color,
    pub commit_cta: Color,
    pub commit_cta_hover: Color,
    pub on_commit: Color,
    pub amber: Color,
    pub red: Color,
    pub danger_cta: Color,
    pub danger_cta_hover: Color,
    pub on_danger: Color,
    pub blue: Color,
    pub graph: GraphColors,
    pub diff: DiffColors,
    pub commit: CommitColors,
    stage: PatchColors,
    unstage: PatchColors,
    patch_text: Color,
    authors: [Color; 6],
    lanes: [Color; 8],
}

pub struct GraphColors {
    pub search_bg: Color,
    pub search_border: Color,
    pub search_icon: Color,
    pub search_field: Color,
    pub search_focus: Color,
    pub search_field_border: Color,
    pub message_selected: Color,
    pub message_text: Color,
    pub message_body: Color,
    pub wip_input: Color,
    pub wip_chip: Color,
    pub head_border: Color,
    pub head_mark: Color,
    pub head_text: Color,
    pub ribbon_opacity: [f32; 2],
    pub ref_text: Color,
    pub remote_border: Color,
    pub remote_connector: Option<Color>,
    pub local_ref: Option<[Color; 2]>,
    pub branch_diamonds: bool,
    pub overflow_badge: Color,
}

pub struct DiffColors {
    pub control: Color,
    pub selected: Color,
    pub selected_hover: Color,
    pub selected_border: Color,
    pub header_text: Color,
    pub minimap: Color,
    pub minimap_delete: Color,
    pub syntax: SyntaxTheme,
    pub add_mark: Color,
    pub del_mark: Color,
    pub add_bg: Color,
    pub add_word: Color,
    pub del_bg: Color,
    pub del_word: Color,
}

pub struct CommitColors {
    pub busy_bg: Color,
    pub waiting_bg: Color,
    pub waiting_border: Color,
    pub waiting_text: Color,
    pub waiting_hover: Color,
}

#[derive(Clone, Copy)]
struct PatchColors {
    bg: Color,
    border: Color,
    hover: Color,
    spinner: Color,
}

impl Theme {
    pub fn get(id: ThemeId) -> &'static Self {
        static THEMES: [OnceLock<Theme>; ThemeId::ALL.len()] =
            [const { OnceLock::new() }; ThemeId::ALL.len()];
        THEMES[id.index()].get_or_init(|| Theme::new(id))
    }

    fn new(id: ThemeId) -> Self {
        let spec = ThemeSpec::for_theme(id);
        let inset = rgb(spec.surfaces.inset);
        let titlebar = rgb(spec.surfaces.titlebar);
        let tab_active = rgb(spec.surfaces.tab_active);
        let tab_hover = rgb(spec.surfaces.tab_hover);
        let toolbar = rgb(spec.surfaces.toolbar);
        let panel = rgb(spec.surfaces.panel);
        let canvas = rgb(spec.surfaces.canvas);
        let elevated = rgb(spec.surfaces.elevated);
        let minimap = rgb(spec.surfaces.minimap);

        let border = rgb(spec.borders.subtle);
        let border_strong = rgb(spec.borders.strong);
        let control_border = rgb(spec.borders.control);
        let focus = rgb(spec.borders.focus);

        let text = rgb(spec.text.primary);
        let dim = rgb(spec.text.dim);
        let muted = rgb(spec.text.muted);
        let text_emphasis = rgb(spec.text.emphasis);
        let text_disabled = rgb(spec.text.disabled);
        let dark = text.luminance() > canvas.luminance();

        let accent = rgb(spec.selection.accent);
        let ui_accent = rgb(spec.selection.ui_accent);
        let cyan = rgb(spec.semantic.cyan);
        let blue = rgb(spec.semantic.blue);
        let green = rgb(spec.semantic.green);
        let amber = rgb(spec.semantic.amber);
        let red = rgb(spec.semantic.red);

        let branch_active_bg = rgb(spec.refs.branch_active_bg);
        let remote_bg = rgb(spec.refs.remote_bg);
        let remote_border = rgb(spec.refs.remote_border);
        let tag_bg = rgb(spec.refs.tag_bg);

        let patch = |spec: palettes::PatchSpec| PatchColors {
            bg: rgb(spec.bg),
            border: rgb(spec.border),
            hover: rgb(spec.hover),
            spinner: rgb(spec.spinner),
        };
        let stage = patch(spec.stage);
        let unstage = patch(spec.unstage);

        let mut kit = Kit::from_palette(PaletteSeed {
            bg: rgb(spec.surfaces.kit_seed_bg),
            fg: text,
            accent,
        });
        kit.c.page = canvas;
        kit.c.bg_base = inset;
        kit.c.bg_deep = titlebar;
        kit.c.layer_01 = panel;
        kit.c.layer_02 = elevated;
        kit.c.layer_03 = rgb(spec.surfaces.layer_03);
        kit.c.layer_04 = if dark { elevated } else { border };
        kit.c.border_muted = border;
        kit.c.border_base = border;
        kit.c.border_strong = border_strong;
        kit.c.border_focus = focus;
        kit.c.border_weak = control_border;
        kit.c.border_hover = control_border;
        kit.c.text_muted = dim;
        kit.c.text_faint = muted;
        kit.c.icon_base = text;
        kit.c.icon_muted = dim;
        kit.c.icon_faint = muted;
        kit.c.surface_float = elevated;
        kit.c.surface_raised = elevated;
        kit.c.hover = if dark {
            Color::WHITE.alpha(0.07)
        } else {
            Color::BLACK.alpha(0.05)
        };
        kit.c.pressed = if dark {
            Color::WHITE.alpha(0.13)
        } else {
            Color::BLACK.alpha(0.10)
        };
        let state = |fg, bg, border| StateColors { fg, bg, border, icon: fg };
        kit.c.success = state(green, branch_active_bg, stage.border);
        kit.c.warning = state(amber, tag_bg, amber);
        kit.c.danger = state(red, unstage.bg, unstage.border);
        kit.c.info = state(blue, remote_bg, remote_border);
        kit.c.submit_fg = on_fill(accent);
        kit.c.submit_icon = kit.c.submit_fg;
        kit.c.bg_accent = ui_accent;
        kit.c.knob_on = on_fill(ui_accent);
        kit.c.knob = if dark { text } else { Color::WHITE };
        kit.radius.xs = 3.0;
        kit.radius.sm = 4.0;
        kit.radius.md = 6.0;
        kit.radius.lg = 8.0;
        kit.metrics.switch_look = Some(SwitchLook {
            track_border: 1.0,
            track_border_off: control_border,
            track_border_on: Color::TRANSPARENT,
            ..SwitchLook::flat(&kit)
        });

        let add_mark = rgb(spec.diff.add_mark).alpha(spec.diff.add_mark_alpha);
        let del_mark = rgb(spec.diff.del_mark).alpha(spec.diff.del_mark_alpha);
        let mut syntax = SyntaxTheme::from_kit(&kit);
        if let Some(syn) = spec.syntax {
            use Syntax::*;
            for (kind, hex) in [
                (Keyword, syn.keyword),
                (String, syn.string),
                (Number, syn.number),
                (Comment, syn.comment),
                (Type, syn.type_),
                (Function, syn.function),
                (Property, syn.property),
                (Punctuation, syn.punctuation),
                (Operator, syn.operator),
                (Variable, syn.variable),
                (Parameter, syn.variable),
                (Attribute, syn.attribute),
                (Regex, syn.regex),
                (Heading, syn.heading),
                (Link, syn.link),
            ] {
                syntax = syntax.with(kind, rgb(hex));
            }
            syntax = syntax
                .with(Inserted, rgb(spec.diff.add_mark))
                .with(Deleted, rgb(spec.diff.del_mark));
        }

        Self {
            kit,
            titlebar,
            tab_active,
            tab_hover,
            toolbar,
            panel,
            canvas,
            inset,
            elevated,
            border,
            border_strong,
            control_border,
            row_hover: rgb(spec.selection.row_hover),
            row_selected: rgb(spec.selection.row_selected),
            selection_edge: spec.selection.edge.map(rgb),
            branch_active_bg,
            branch_active_fg: rgb(spec.refs.branch_active_fg),
            text,
            text_dim: dim,
            text_muted: muted,
            text_emphasis,
            text_disabled,
            file_path: spec.text.file_path.map(|colors| colors.map(rgb)),
            cyan,
            cyan_bg: rgb(spec.refs.head_bg),
            remote_bg,
            remote_fg: rgb(spec.refs.remote_fg),
            tag_bg,
            tag_fg: rgb(spec.refs.tag_fg),
            stash_fg: rgb(spec.refs.stash_fg),
            accent,
            ui_accent,
            green,
            commit_cta: rgb(spec.commit.cta),
            commit_cta_hover: rgb(spec.commit.cta_hover),
            on_commit: rgb(spec.commit.on_commit),
            amber,
            red,
            danger_cta: rgb(spec.semantic.danger_cta),
            danger_cta_hover: rgb(spec.semantic.danger_cta_hover),
            on_danger: rgb(spec.semantic.on_danger),
            blue,
            graph: GraphColors {
                search_bg: rgb(spec.search.bg),
                search_border: rgb(spec.search.border),
                search_icon: rgb(spec.search.icon),
                search_field: rgb(spec.search.field),
                search_focus: rgb(spec.search.focus),
                search_field_border: rgb(spec.search.field_border),
                message_selected: rgb(spec.selection.message_selected),
                message_text: rgb(spec.text.message),
                message_body: rgb(spec.text.message_body),
                wip_input: rgb(spec.graph.wip_input),
                wip_chip: rgb(spec.text.wip_chip),
                head_border: rgb(spec.refs.head_border),
                head_mark: rgb(spec.refs.head_mark),
                head_text: rgb(spec.refs.head_text),
                ribbon_opacity: spec.graph.ribbon_opacity,
                ref_text: rgb(spec.text.ref_text),
                remote_border,
                remote_connector: spec.refs.remote_connector.map(rgb),
                local_ref: spec.refs.local.map(|colors| colors.map(rgb)),
                branch_diamonds: spec.graph.branch_diamonds,
                overflow_badge: rgb(spec.refs.overflow_badge),
            },
            diff: DiffColors {
                control: rgb(spec.diff.control),
                selected: rgb(spec.selection.diff_selected),
                selected_hover: rgb(spec.selection.diff_selected_hover),
                selected_border: rgb(spec.selection.diff_selected_border),
                header_text: rgb(spec.diff.header_text),
                minimap,
                minimap_delete: rgb(spec.diff.minimap_delete),
                syntax,
                add_mark,
                del_mark,
                add_bg: rgb(spec.diff.add_bg),
                add_word: rgb(spec.diff.add_word),
                del_bg: rgb(spec.diff.del_bg),
                del_word: rgb(spec.diff.del_word),
            },
            commit: CommitColors {
                busy_bg: rgb(spec.commit.busy_bg),
                waiting_bg: rgb(spec.commit.waiting_bg),
                waiting_border: rgb(spec.commit.waiting_border),
                waiting_text: rgb(spec.commit.waiting_text),
                waiting_hover: rgb(spec.commit.waiting_hover),
            },
            stage,
            unstage,
            patch_text: rgb(spec.text.patch),
            authors: spec.graph.authors.map(rgb),
            lanes: spec.graph.lanes.map(rgb),
        }
    }

    pub fn is_dark(&self) -> bool {
        self.text.luminance() > self.canvas.luminance()
    }

    pub fn ui_accent(&self) -> Color {
        self.ui_accent
    }

    pub fn contrast_ink(bg: Color) -> Color {
        on_fill(bg)
    }

    pub fn lane_color(&self, idx: usize) -> Color {
        self.lanes[idx % self.lanes.len()]
    }

    pub fn author_tint(&self, email: &str) -> Color {
        let hash = email.trim().bytes().fold(0usize, |acc, byte| {
            acc.wrapping_mul(31).wrapping_add(byte as usize)
        });
        self.authors[hash % self.authors.len()]
    }

    pub fn stage_outline_btn(
        &self,
        key: impl rune::IntoMemoKey,
        label: impl rune::IntoTextStr,
        height: f32,
    ) -> El {
        self.patch_btn(key, label, height, self.stage, false)
    }

    pub fn unstage_outline_btn(
        &self,
        key: impl rune::IntoMemoKey,
        label: impl rune::IntoTextStr,
        height: f32,
    ) -> El {
        self.patch_btn(key, label, height, self.unstage, false)
    }

    pub fn stage_loading_btn(
        &self,
        key: impl rune::IntoMemoKey,
        label: impl rune::IntoTextStr,
        height: f32,
    ) -> El {
        self.patch_btn(key, label, height, self.stage, true)
    }

    pub fn unstage_loading_btn(
        &self,
        key: impl rune::IntoMemoKey,
        label: impl rune::IntoTextStr,
        height: f32,
    ) -> El {
        self.patch_btn(key, label, height, self.unstage, true)
    }

    fn patch_btn(
        &self,
        key: impl rune::IntoMemoKey,
        label: impl rune::IntoTextStr,
        height: f32,
        role: PatchColors,
        loading: bool,
    ) -> El {
        let mut button = row()
            .key(key)
            .px(if height <= 23.5 { 8.0 } else { 9.0 })
            .h(height)
            .radius(3.0)
            .fill(role.bg)
            .border(1.0, role.border)
            .center();
        button = if loading {
            button.gap(5.0).child(
                Spinner::new()
                    .size(11.5)
                    .color(role.spinner)
                    .build(&self.kit),
            )
        } else {
            button.hover(role.hover)
        };
        button.child(
            ui_text(label, 12.0, 600.0, self.patch_text),
        )
    }
}

fn contrast(a: Color, b: Color) -> f32 {
    let (a, b) = (a.luminance() + 0.05, b.luminance() + 0.05);
    a.max(b) / a.min(b)
}

fn on_fill(bg: Color) -> Color {
    if contrast(Color::BLACK, bg) >= contrast(Color::WHITE, bg) {
        Color::BLACK
    } else {
        Color::WHITE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alternate_themes_balance_contrast_on_rendered_surfaces() {
        for id in ThemeId::ALL
            .into_iter()
            .filter(|id| *id != ThemeId::GitSquid)
        {
            let theme = Theme::get(id);
            let check = |label: &str, ink, fill, min| {
                let ratio = contrast(ink, fill);
                assert!(ratio >= min, "{id:?} {label}: {ratio:.2} is below {min:.2}");
            };
            check("text/canvas", theme.text, theme.canvas, 7.0);
            check("text/panel", theme.text, theme.panel, 7.0);
            check("text_dim/panel", theme.text_dim, theme.panel, 5.0);
            check("text_muted/panel", theme.text_muted, theme.panel, 4.5);
            check("text_muted/elevated", theme.text_muted, theme.elevated, 4.5);
            check("text_muted/row_selected", theme.text_muted, theme.row_selected, 4.5);
            check("text_disabled/toolbar", theme.text_disabled, theme.toolbar, 3.0);
            check("control_border/panel", theme.control_border, theme.panel, 3.0);
            check("control_border/elevated", theme.control_border, theme.elevated, 3.0);
            check("head_text/cyan_bg", theme.graph.head_text, theme.cyan_bg, 4.5);
            check("head_mark/cyan_bg", theme.graph.head_mark, theme.cyan_bg, 3.0);
            check("branch_active", theme.branch_active_fg, theme.branch_active_bg, 4.5);
            check("remote", theme.remote_fg, theme.remote_bg, 4.5);
            check("tag", theme.tag_fg, theme.tag_bg, 4.5);
            check("commit_cta", theme.on_commit, theme.commit_cta, 4.5);
            check("commit_cta_hover", theme.on_commit, theme.commit_cta_hover, 4.5);
            check("commit_waiting", theme.commit.waiting_text, theme.commit.waiting_bg, 4.5);
            check("danger_cta", theme.on_danger, theme.danger_cta, 4.5);
            check("danger_cta_hover", theme.on_danger, theme.danger_cta_hover, 4.5);
            check("add_mark/add_bg", theme.diff.add_mark, theme.diff.add_bg, 4.5);
            check("del_mark/del_bg", theme.diff.del_mark, theme.diff.del_bg, 4.5);

            if let Some([directory, basename]) = theme.file_path {
                for (name, fill) in [("panel", theme.panel), ("selection", theme.row_selected)] {
                    check(&format!("directory/{name}"), directory, fill, 4.5);
                    check(&format!("basename/{name}"), basename, fill, 7.0);
                }
            }
            if let Some(edge) = theme.selection_edge {
                check("selection edge/selection", edge, theme.row_selected, 3.0);
                check("selection edge/active tab", edge, theme.tab_active, 3.0);
            }
            if let Some([background, foreground]) = theme.graph.local_ref {
                check("local ref", foreground, background, 4.5);
            }

            for (idx, lane) in theme.lanes.into_iter().enumerate() {
                check(&format!("lane[{idx}]/canvas"), lane, theme.canvas, 4.5);
            }
            for (idx, author) in theme.authors.into_iter().enumerate() {
                check(&format!("author[{idx}]"), theme.text_emphasis, author, 4.5);
            }
            for (bg_name, fill) in [
                ("add_word", theme.diff.add_word),
                ("del_word", theme.diff.del_word),
                ("canvas", theme.canvas),
            ] {
                for kind in [
                    Syntax::Keyword,
                    Syntax::String,
                    Syntax::Number,
                    Syntax::Comment,
                    Syntax::Type,
                    Syntax::Function,
                    Syntax::Property,
                    Syntax::Variable,
                ] {
                    check(
                        &format!("syntax.{kind:?}/{bg_name}"),
                        theme.diff.syntax.color(kind),
                        fill,
                        4.5,
                    );
                }
            }
        }
    }
}

pub fn ui_font(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight)
}

pub fn mono_font(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight).mono()
}

pub(super) fn ui_text(content: impl rune::IntoTextStr, size: f32, weight: f32, color: Color) -> El {
    text(content).font(ui_font(size, weight)).color(color)
}

pub(super) fn mono_text(content: impl rune::IntoTextStr, size: f32, weight: f32, color: Color) -> El {
    text(content).font(mono_font(size, weight)).color(color)
}

// Inline 16 × 16 SVG icons share the same view box.
macro_rules! svg_icon {
    ($id:ident, $name:literal, $body:literal) => {
        pub static $id: Icon = Icon { name: $name, view: 16.0, body: $body };
    };
}

svg_icon!(ICON_BRANCH, "gs-branch",
    r#"<path d="M5 3v10M5 3a1.5 1.5 0 1 0 0 3 1.5 1.5 0 0 0 0-3Zm0 10a1.5 1.5 0 1 0 0-3 1.5 1.5 0 0 0 0 3Zm6-8a1.5 1.5 0 1 0 0 3 1.5 1.5 0 0 0 0-3Zm0 3c0 3-6 2-6 5" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#
);
svg_icon!(ICON_REMOTE, "gs-remote",
    r#"<path d="M4.5 12h7.2a2.6 2.6 0 0 0 .3-5.18A3.8 3.8 0 0 0 4.6 5.8 2.8 2.8 0 0 0 4.5 12Z" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linejoin="round"/>"#
);
svg_icon!(ICON_LAPTOP, "gs-laptop",
    r#"<rect x="3" y="3.5" width="10" height="7" rx="1" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M1.5 12.5h13" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#
);
svg_icon!(ICON_TAG, "gs-tag",
    r#"<path d="M2.5 8.5V3.5a1 1 0 0 1 1-1h5l5 5-5 5-6-4Z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/><circle cx="5.5" cy="5.5" r="1" fill="currentColor"/>"#
);
svg_icon!(ICON_STASH, "gs-stash",
    r#"<path d="M1.5 8 4 3.5h8L14.5 8v4a.5.5 0 0 1-.5.5H2a.5.5 0 0 1-.5-.5V8Zm0 0h4l1 1.5h3l1-1.5h4" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" stroke-linecap="round"/>"#
);
svg_icon!(ICON_WORKTREE, "gs-worktree",
    r#"<path d="M8 2.5v11M8 5.5L4.5 8M8 7.5l3.5 2.5M4.5 3.5h7" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#
);
svg_icon!(ICON_SUBMODULE, "gs-submodule",
    r#"<rect x="2.5" y="2.5" width="11" height="11" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.3"/><rect x="5.5" y="5.5" width="5" height="5" rx="0.5" fill="currentColor"/>"#
);
svg_icon!(ICON_UNDO, "gs-undo",
    r#"<path d="M6 4.5 2.5 8 6 11.5M3 8h6.5a4 4 0 1 1 0 8H7" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#
);
svg_icon!(ICON_REDO, "gs-redo",
    r#"<path d="M10 4.5 13.5 8 10 11.5M13 8H6.5a4 4 0 1 0 0 8H9" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#
);
svg_icon!(ICON_FETCH, "gs-fetch",
    r#"<path d="M8 2.5v8M5 8l3 3 3-3M2.5 13h11" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"/>"#
);
svg_icon!(ICON_PUSH, "gs-push",
    r#"<path d="M8 10.5v-8M5 5.5 8 2.5l3 3M2.5 13h11" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"/>"#
);
svg_icon!(ICON_POP, "gs-pop",
    r#"<path d="M3 10v2.5h10V10M8 2.5v6.5M5.5 5 8 2.5 10.5 5" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#
);
svg_icon!(ICON_SEARCH, "gs-search",
    r#"<circle cx="7" cy="7" r="4.3" fill="none" stroke="currentColor" stroke-width="1.4"/><path d="m10.3 10.3 3.2 3.2" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>"#
);
svg_icon!(ICON_CLOSE, "gs-close",
    r#"<path d="m4.2 4.2 7.6 7.6m0-7.6-7.6 7.6" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>"#
);
svg_icon!(ICON_PLUS, "gs-plus",
    r#"<path d="M8 3.2v9.6M3.2 8h9.6" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>"#
);
svg_icon!(ICON_SETTINGS, "gs-settings",
    r#"<circle cx="8" cy="8" r="2.3" fill="none" stroke="currentColor" stroke-width="1.35"/><path d="M8 1.8v1.6M8 12.6v1.6M1.8 8h1.6M12.6 8h1.6M3.6 3.6l1.1 1.1M11.3 11.3l1.1 1.1M12.4 3.6l-1.1 1.1M4.7 11.3l-1.1 1.1" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#
);
svg_icon!(ICON_CHEVRON_DOWN, "gs-chev-down",
    r#"<path d="m4 6 4 4 4-4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#
);
svg_icon!(ICON_CHEVRON_RIGHT, "gs-chev-right",
    r#"<path d="m6 4 4 4-4 4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#
);
svg_icon!(ICON_CHECK, "gs-check",
    r#"<path d="m3.5 8.5 3 3 6-6.5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#
);
svg_icon!(ICON_COPY, "gs-copy",
    r#"<rect x="5.5" y="5.5" width="7.5" height="8" rx="1" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M10.5 5.5V3.5a1 1 0 0 0-1-1h-6a1 1 0 0 0-1 1v7a1 1 0 0 0 1 1h2" fill="none" stroke="currentColor" stroke-width="1.3"/>"#
);
svg_icon!(ICON_FOLDER, "gs-folder",
    r#"<path d="M2 4.5a1 1 0 0 1 1-1h3.5l1.5 1.5H13a1 1 0 0 1 1 1v6.5a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1v-8Z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/>"#
);
svg_icon!(ICON_SIGNATURE, "gs-signature",
    r#"<path d="M8.5 14h-5V2h6l3 3v2M9.5 2v3h3M5.5 11h2m1 1 1.8 1.8 3.7-4" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#
);
svg_icon!(ICON_PENCIL, "gs-pencil",
    r#"<path d="m10.8 2.8 2.4 2.4-7.2 7.2-3 .6.6-3 7.2-7.2Z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/>"#
);
svg_icon!(ICON_TREE, "gs-tree",
    r#"<path d="M3.5 3v10M3.5 6H9M3.5 11H9" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/><rect x="9.5" y="4.5" width="4" height="3" rx="0.5" fill="currentColor"/><rect x="9.5" y="9.5" width="4" height="3" rx="0.5" fill="currentColor"/>"#
);
svg_icon!(ICON_LIST, "gs-list",
    r#"<path d="M3 4.5h10M3 8h10M3 11.5h10" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#
);
svg_icon!(ICON_SIDEBAR, "gs-sidebar",
    r#"<rect x="2" y="3" width="12" height="10" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M6 3v10" stroke="currentColor" stroke-width="1.3"/>"#
);
svg_icon!(ICON_SPLIT, "gs-split",
    r#"<rect x="2" y="3" width="12" height="10" rx="1.2" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M8 3v10" stroke="currentColor" stroke-width="1.3"/>"#
);
svg_icon!(ICON_HUNK, "gs-hunk",
    r#"<rect x="2.5" y="2.5" width="11" height="4.2" rx="0.8" fill="none" stroke="currentColor" stroke-width="1.25"/><rect x="2.5" y="9.3" width="11" height="4.2" rx="0.8" fill="none" stroke="currentColor" stroke-width="1.25"/>"#
);
svg_icon!(ICON_TRASH, "gs-trash",
    r#"<path d="M3 4.5h10M6 4.5V3a.5.5 0 0 1 .5-.5h3a.5.5 0 0 1 .5.5v1.5M4.5 4.5l.6 8.5a1 1 0 0 0 1 .9h3.8a1 1 0 0 0 1-.9l.6-8.5M6.8 7v4.2M9.2 7v4.2" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#
);
svg_icon!(ICON_MINUS, "gs-minus",
    r#"<path d="M3.2 8h9.6" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>"#
);
svg_icon!(ICON_COMMIT, "gs-commit",
    r#"<path d="M2 8h3.7M10.3 8H14" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/><circle cx="8" cy="8" r="2.3" fill="none" stroke="currentColor" stroke-width="1.4"/>"#
);
svg_icon!(ICON_ARROW_UP, "gs-arrow-up",
    r#"<path d="M8 12.5V3.5M4.5 7 8 3.5 11.5 7" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"/>"#
);
svg_icon!(ICON_ARROW_DOWN, "gs-arrow-down",
    r#"<path d="M8 3.5v9M4.5 9 8 12.5 11.5 9" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"/>"#
);
svg_icon!(ICON_PILCROW, "gs-pilcrow",
    r#"<path d="M10.5 3v10M8 3v10M10.5 3H6.8a2.6 2.6 0 0 0 0 5.2H8" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#
);
svg_icon!(ICON_WRAP, "gs-wrap",
    r#"<path d="M2.5 4.2h11M2.5 8h8.2a2 2 0 1 1 0 4H8.2m1.8-1.8L8.2 12l1.8 1.8M2.5 11.8h3.5" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#
);
svg_icon!(ICON_SLIDERS, "gs-sliders",
    r#"<path d="M2.5 4.2h4.2M9.8 4.2h3.7M2.5 8h1.7M7.3 8h6.2M2.5 11.8h6.2M11.8 11.8h1.7" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><circle cx="8.2" cy="4.2" r="1.5" fill="none" stroke="currentColor" stroke-width="1.35"/><circle cx="5.7" cy="8" r="1.5" fill="none" stroke="currentColor" stroke-width="1.35"/><circle cx="10.2" cy="11.8" r="1.5" fill="none" stroke="currentColor" stroke-width="1.35"/>"#
);
svg_icon!(ICON_USER, "gs-user",
    r#"<circle cx="8" cy="5.3" r="2.6" fill="none" stroke="currentColor" stroke-width="1.35"/><path d="M3.2 13.2a4.8 4.8 0 0 1 9.6 0" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#
);
svg_icon!(ICON_LAYERS, "gs-layers",
    r#"<path d="M8 2.4 2.5 5.3 8 8.2l5.5-2.9L8 2.4ZM2.5 8.1 8 11l5.5-2.9M2.5 10.9 8 13.8l5.5-2.9" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#
);
svg_icon!(ICON_ALERT, "gs-alert",
    r#"<path d="M8 2.6 1.8 13.2h12.4L8 2.6ZM8 6.4v3.4" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/><circle cx="8" cy="11.6" r="0.7" fill="currentColor"/>"#
);
svg_icon!(ICON_CHECK_CIRCLE, "gs-check-circle",
    r#"<circle cx="8" cy="8" r="5.8" fill="none" stroke="currentColor" stroke-width="1.35"/><path d="m5.6 8.2 1.6 1.6 3.3-3.5" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"/>"#
);
svg_icon!(ICON_INFO, "gs-info",
    r#"<circle cx="8" cy="8" r="5.8" fill="none" stroke="currentColor" stroke-width="1.35"/><circle cx="8" cy="5.4" r="0.75" fill="currentColor"/><path d="M8 7.6v3.2" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#
);
svg_icon!(ICON_ERROR_CIRCLE, "gs-error-circle",
    r#"<circle cx="8" cy="8" r="5.8" fill="none" stroke="currentColor" stroke-width="1.35"/><path d="m5.8 5.8 4.4 4.4m0-4.4-4.4 4.4" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#
);
svg_icon!(ICON_GITHUB, "gs-github",
    r#"<path d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27s1.36.09 2 .27c1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.01 8.01 0 0 0 16 8c0-4.42-3.58-8-8-8Z" fill="currentColor"/>"#
);
svg_icon!(ICON_GITLAB, "gs-gitlab",
    r#"<path d="M14.6 8.8 13.7 6l-1.3-3.9a.35.35 0 0 0-.66 0L10.4 6H5.6L4.26 2.1a.35.35 0 0 0-.66 0L2.3 6 1.4 8.8a.7.7 0 0 0 .25.78L8 14.2l6.35-4.62a.7.7 0 0 0 .25-.78Z" fill="currentColor"/>"#
);
svg_icon!(ICON_EXTERNAL_LINK, "gs-external-link",
    r#"<path d="M9.5 3h3.5v3.5M13 3 7.5 8.5M11.5 9v3a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V5.5a1 1 0 0 1 1-1h3" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#
);
