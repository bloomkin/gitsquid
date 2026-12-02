mod palettes;

use std::sync::OnceLock;

use rune::theme::srgb_decode;
use rune::{Color, El, Icon, TextStyle, row, text};
use rune_kit::syntax::{Syntax, SyntaxTheme};
use rune_kit::{Kit, PaletteSeed, Spinner, StateColors, SwitchLook};

use crate::config::ThemeId;
use palettes::Colors;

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
    pub selection_edge: Color,
    pub branch_active_bg: Color,
    pub branch_active_fg: Color,
    pub text: Color,
    pub text_dim: Color,
    pub text_muted: Color,
    pub text_emphasis: Color,
    pub cyan: Color,
    pub cyan_bg: Color,
    pub remote_bg: Color,
    pub remote_fg: Color,
    pub tag_bg: Color,
    pub tag_fg: Color,
    pub stash_fg: Color,
    pub accent: Color,
    pub green: Color,
    pub commit_cta: Color,
    pub commit_cta_hover: Color,
    pub on_commit: Color,
    pub amber: Color,
    pub red: Color,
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
    pub ready_border: Option<Color>,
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
        let c = Colors::for_theme(id);
        let [
            crust,
            mantle,
            base,
            surface,
            border,
            border_strong,
            text,
            dim,
            muted,
        ] = [
            c.crust,
            c.mantle,
            c.base,
            c.surface,
            c.border,
            c.border_strong,
            c.text,
            c.subtext,
            c.muted,
        ]
        .map(rgb);
        let [accent, cyan, blue, green, yellow, red, orange, pink] = [
            c.accent, c.cyan, c.blue, c.green, c.yellow, c.red, c.orange, c.pink,
        ]
        .map(rgb);
        let original = id == ThemeId::Original;
        // The Original theme has explicit colors for roles that the other palettes derive.
        let color = |themed, original_hex| if original { rgb(original_hex) } else { themed };
        let dark = text.luminance() > base.luminance();
        let fill = |hue, bg, ratio, strength| tinted_fill(hue, bg, ratio, dark, strength);
        let row_selected = fill(accent, base, 1.46, 0.40);
        let selected_hover = fill(accent, base, 1.58, 0.44);
        let text_bg = limiting_surface([surface, row_selected, selected_hover], dark);
        let adjust = |ink, bg, min, max| bound_contrast(ink, bg, dark, min, max);
        let main_text = if original {
            text
        } else {
            adjust(text, base, 7.0, 13.0)
        };
        let dim = color(adjust(dim, text_bg, 5.2, 7.0), c.subtext);
        let muted = color(adjust(muted, text_bg, 4.65, 5.2), c.muted);
        let accent_ink = color(adjust(accent, text_bg, 4.65, 7.0), c.accent);
        let focus = color(adjust(accent, text_bg, 3.25, 4.5), c.accent);
        let control_border = color(
            adjust(
                border_strong,
                limiting_surface([surface, mantle], dark),
                3.05,
                3.25,
            ),
            c.border_strong,
        );
        let status = |hue| {
            let bg = fill(hue, base, 1.17, 0.55);
            let edge_bg = limiting_surface([bg, surface, row_selected], dark);
            StateColors {
                fg: adjust(hue, limiting_surface([bg, text_bg], dark), 4.65, 7.0),
                bg,
                border: adjust(hue, edge_bg, 3.15, 3.5),
                icon: adjust(hue, edge_bg, 3.25, 5.0),
            }
        };
        let success = status(green);
        let warning = status(yellow);
        let danger = status(red);
        let info = status(blue);
        let head_bg = fill(cyan, base, 1.60, 0.60);
        let head_mark = color(adjust(cyan, head_bg, 3.35, 4.25), c.cyan);
        let stash_bg = fill(accent, base, 1.23, 0.55);
        let add_bg = color(fill(green, base, 1.14, 0.62), 0x193326);
        let del_bg = color(fill(red, base, 1.14, 0.62), 0x391c22);
        let add_word = color(fill(green, base, 1.32, 0.70), 0x285a3f);
        let del_word = color(fill(red, base, 1.32, 0.70), 0x662733);
        let mut kit = Kit::from_palette(PaletteSeed {
            bg: if original { mantle } else { base },
            fg: main_text,
            accent: accent_ink,
        });
        kit.c.page = base;
        kit.c.bg_base = crust;
        kit.c.bg_deep = color(crust, 0x181c24);
        kit.c.layer_01 = mantle;
        kit.c.layer_02 = surface;
        kit.c.layer_03 = color(border, 0x2f3646);
        kit.c.border_muted = border;
        kit.c.border_base = border;
        kit.c.border_strong = border_strong;
        kit.c.border_focus = focus;
        kit.c.text_muted = dim;
        kit.c.text_faint = muted;
        kit.c.surface_float = surface;
        kit.c.surface_raised = surface;
        if original {
            kit.c.hover = Color::WHITE.alpha(0.07);
            kit.c.pressed = Color::WHITE.alpha(0.13);
            kit.c.success.fg = green;
            kit.c.warning.fg = yellow;
            kit.c.danger.fg = red;
        } else {
            kit.c.success = success;
            kit.c.warning = warning;
            kit.c.danger = danger;
            kit.c.info = info;
            kit.c.icon_base = main_text;
            kit.c.icon_muted = dim;
            kit.c.icon_faint = muted;
            kit.c.border_weak = control_border;
            kit.c.border_hover = control_border;
            kit.c.submit_fg = on_fill(accent_ink);
            kit.c.submit_icon = kit.c.submit_fg;
        }
        kit.radius.xs = 3.0;
        kit.radius.sm = 4.0;
        kit.radius.md = 6.0;
        kit.radius.lg = 8.0;
        kit.c.bg_accent = if original { cyan } else { accent_ink };
        kit.c.knob_on = on_fill(kit.c.bg_accent);
        kit.c.layer_04 = if dark { surface } else { border };
        kit.c.knob = if dark { main_text } else { Color::WHITE };
        kit.metrics.switch_look = Some(SwitchLook {
            track_border: 1.0,
            track_border_off: control_border,
            track_border_on: Color::TRANSPARENT,
            ..SwitchLook::flat(&kit)
        });

        let commit_cta = color(
            fill(green, mantle, if dark { 2.45 } else { 1.55 }, 0.72),
            0x238636,
        );
        let commit_hover = color(
            fill(green, mantle, if dark { 2.68 } else { 1.73 }, 0.76),
            0x2ea043,
        );
        let commit_border = (!original).then(|| {
            adjust(
                green,
                limiting_surface([mantle, commit_hover], dark),
                3.2,
                3.2,
            )
        });
        let on_commit = color(
            adjust(
                main_text,
                limiting_surface([commit_cta, commit_hover], dark),
                4.7,
                7.0,
            ),
            0xffffff,
        );
        let selection_edge = if original { Color::TRANSPARENT } else { focus };
        let selection_border = adjust(accent, row_selected, 3.2, 4.0);
        let cyan_text = adjust(cyan, text_bg, 4.65, 7.0);
        let patch = |role: StateColors, bg, border, hover, spinner| PatchColors {
            bg: color(role.bg, bg),
            border: color(role.border, border),
            hover: color(role.bg.mix(role.border, 0.12), hover),
            spinner: color(role.fg, spinner),
        };
        let syntax = SyntaxTheme::from_kit(&kit);
        let syntax = if original {
            syntax
        } else {
            readable_syntax(
                syntax,
                limiting_surface([base, add_word, del_word], dark),
                dark,
            )
        };
        let lanes = if original {
            [
                0x1cc7d0, 0x2b82ff, 0x2ecc71, 0x9b5de5, 0xff8b00, 0xec4899, 0xeab308, 0x14b8a6,
            ]
            .map(rgb)
        } else {
            [cyan, blue, green, accent, orange, pink, yellow, red]
                .map(|color| adjust(color, base, 4.0, 6.2))
        };
        Self {
            kit,
            panel: mantle,
            canvas: base,
            inset: crust,
            elevated: surface,
            border,
            border_strong,
            control_border,
            text: main_text,
            text_dim: dim,
            text_muted: muted,
            commit_cta,
            on_commit,
            titlebar: color(crust, 0x181c24),
            tab_active: color(surface, 0x262b36),
            tab_hover: color(mantle, 0x202530),
            toolbar: color(mantle, 0x212631),
            row_hover: color(fill(accent, base, 1.13, 0.16), 0x212733),
            row_selected: color(row_selected, 0x1f3a4d),
            selection_edge,
            branch_active_bg: color(success.bg, 0x1b3329),
            branch_active_fg: color(success.fg, 0x4ade80),
            text_emphasis: color(main_text, 0xffffff),
            cyan: color(cyan_text, c.cyan),
            cyan_bg: color(head_bg, 0x1a5c6c),
            remote_bg: color(info.bg, 0x213440),
            remote_fg: color(info.fg, 0x9cd0e0),
            tag_bg: color(warning.bg, 0x422d12),
            tag_fg: color(warning.fg, 0xfbbf24),
            stash_fg: color(adjust(accent, stash_bg, 4.65, 7.0), 0xc084fc),
            accent: accent_ink,
            green: color(success.fg, c.green),
            commit_cta_hover: commit_hover,
            amber: color(warning.fg, c.yellow),
            red: color(danger.fg, c.red),
            on_danger: color(on_fill(danger.fg), 0xffffff),
            blue: color(info.fg, c.blue),
            graph: GraphColors {
                search_bg: color(row_selected, 0x3a5a8c),
                search_border: color(selection_border, 0x4f74ad),
                search_icon: color(text, 0xdbeafe),
                search_field: color(crust, 0x2a436b),
                search_focus: color(focus, 0x7cb3ff),
                search_field_border: color(selection_border, 0x4c6fa6),
                message_selected: color(row_selected, 0x1e324a),
                message_text: color(dim, 0xcbd5e1),
                message_body: color(muted, 0x6d7787),
                wip_input: color(crust, 0x1b2430),
                wip_chip: color(text, 0xdce2ec),
                head_border: color(adjust(cyan, head_bg, 3.2, 3.6), 0x2890a4),
                head_mark,
                head_text: color(adjust(main_text, head_bg, 4.65, 8.0), 0xffffff),
                ribbon_opacity: if original {
                    [0.08, 0.28]
                } else {
                    [0.045, 0.16]
                },
                ref_text: color(text, 0xdce2ec),
                remote_border: color(info.bg, 0x335364),
                overflow_badge: color(surface, 0x2b323e),
            },
            diff: DiffColors {
                control: color(mantle, 0x1b1f29),
                selected: color(row_selected, 0x283c5c),
                selected_hover: color(selected_hover, 0x314a70),
                selected_border: color(selection_border, 0x3f5e8c),
                header_text: color(dim, 0xcbd5e1),
                minimap: color(crust, 0x161920),
                minimap_delete: color(danger.fg, 0xe05252),
                syntax,
                add_mark: if original {
                    green.alpha(0.85)
                } else {
                    adjust(green, add_bg, 4.65, 6.0)
                },
                del_mark: if original {
                    red.alpha(0.85)
                } else {
                    adjust(red, del_bg, 4.65, 6.0)
                },
                add_bg,
                add_word,
                del_bg,
                del_word,
            },
            commit: CommitColors {
                busy_bg: color(commit_cta, 0x1f6f3b),
                ready_border: commit_border,
                waiting_bg: color(success.bg, 0x1f3a29),
                waiting_border: color(success.border, 0x2d5a3d),
                waiting_text: color(muted, 0x7ca98a),
                waiting_hover: color(fill(green, base, 1.30, 0.60), 0x264833),
            },
            stage: patch(success, 0x283e32, 0x48a854, 0x324f3f, c.green),
            unstage: patch(danger, 0x442a2e, 0xd94b4b, 0x56353a, c.red),
            patch_text: color(main_text, 0xdce2eb),
            authors: if original {
                [0x1e4d40, 0x1f3b5c, 0x4a295c, 0x52341b, 0x1c4a5c, 0x4c243b].map(rgb)
            } else {
                [lanes[0], lanes[1], lanes[3], lanes[4], lanes[2], lanes[5]]
                    .map(|lane| fill(lane, base, 1.20, 0.60))
            },
            lanes,
        }
    }

    pub fn is_dark(&self) -> bool {
        self.text.luminance() > self.canvas.luminance()
    }

    pub fn ui_accent(&self) -> Color {
        if self.selection_edge.a > 0.0 {
            self.accent
        } else {
            self.cyan
        }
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
        key: impl Into<String>,
        label: impl Into<String>,
        height: f32,
    ) -> El {
        self.patch_btn(key, label, height, self.stage, false)
    }

    pub fn unstage_outline_btn(
        &self,
        key: impl Into<String>,
        label: impl Into<String>,
        height: f32,
    ) -> El {
        self.patch_btn(key, label, height, self.unstage, false)
    }

    pub fn stage_loading_btn(
        &self,
        key: impl Into<String>,
        label: impl Into<String>,
        height: f32,
    ) -> El {
        self.patch_btn(key, label, height, self.stage, true)
    }

    pub fn unstage_loading_btn(
        &self,
        key: impl Into<String>,
        label: impl Into<String>,
        height: f32,
    ) -> El {
        self.patch_btn(key, label, height, self.unstage, true)
    }

    fn patch_btn(
        &self,
        key: impl Into<String>,
        label: impl Into<String>,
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
            text(label)
                .font(ui_font(12.0, 600.0))
                .color(self.patch_text),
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

// Tone adjustments mix in linear light so the desired luminance is exact. Mixing with
// black or white keeps the source hue instead of pulling status colors toward the text hue.
fn at_luminance(color: Color, target: f32) -> Color {
    let source = color.luminance();
    let target = target.clamp(0.0, 1.0);
    if target < source {
        color.mix(Color::BLACK, 1.0 - target / source)
    } else if target > source {
        color.mix(Color::WHITE, (target - source) / (1.0 - source))
    } else {
        color
    }
}

fn contrast_luminance(bg: Color, ratio: f32, brighter: bool) -> f32 {
    let base = bg.luminance() + 0.05;
    if brighter {
        base * ratio - 0.05
    } else {
        base / ratio - 0.05
    }
}

fn bound_contrast(ink: Color, bg: Color, brighter: bool, min: f32, max: f32) -> Color {
    let min_l = contrast_luminance(bg, min, brighter);
    let max_l = contrast_luminance(bg, max, brighter);
    at_luminance(
        ink,
        ink.luminance().clamp(min_l.min(max_l), min_l.max(max_l)),
    )
}

fn tinted_fill(hue: Color, bg: Color, ratio: f32, brighter: bool, strength: f32) -> Color {
    let target = contrast_luminance(bg, ratio, brighter);
    at_luminance(bg, target).mix(at_luminance(hue, target), strength)
}

fn limiting_surface<const N: usize>(surfaces: [Color; N], dark: bool) -> Color {
    let ink = if dark { Color::WHITE } else { Color::BLACK };
    surfaces
        .into_iter()
        .min_by(|a, b| contrast(ink, *a).total_cmp(&contrast(ink, *b)))
        .expect("at least one surface")
}

fn readable_syntax(mut syntax: SyntaxTheme, bg: Color, dark: bool) -> SyntaxTheme {
    use Syntax::*;
    for kind in [
        Keyword,
        String,
        Number,
        Comment,
        Type,
        Function,
        Property,
        Punctuation,
        Inserted,
        Deleted,
        Parameter,
        Heading,
        Link,
        Operator,
        Regex,
        Attribute,
        Variable,
    ] {
        syntax = syntax.with(
            kind,
            bound_contrast(syntax.color(kind), bg, dark, 4.65, 8.5),
        );
    }
    syntax
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alternate_themes_balance_contrast_on_rendered_surfaces() {
        for id in ThemeId::ALL
            .into_iter()
            .filter(|id| *id != ThemeId::Original)
        {
            let theme = Theme::get(id);
            let check = |ink, fill, min| {
                let ratio = contrast(ink, fill);
                assert!(ratio >= min, "{id:?}: {ratio:.2} is below {min:.2}");
            };
            for fill in [theme.commit_cta, theme.commit_cta_hover] {
                check(theme.on_commit, fill, 4.5);
                assert!(
                    contrast(fill, theme.panel) < 3.0,
                    "{id:?}: commit fill is too strong"
                );
            }
            check(theme.commit.ready_border.unwrap(), theme.panel, 3.0);
            check(theme.graph.head_text, theme.cyan_bg, 4.5);
            check(theme.graph.head_mark, theme.cyan_bg, 3.0);
            check(theme.selection_edge, theme.row_selected, 3.0);
            check(theme.control_border, theme.elevated, 3.0);
            check(theme.text_muted, theme.elevated, 4.5);
            for lane in theme.lanes {
                assert!(
                    (3.9..=6.3).contains(&contrast(lane, theme.canvas)),
                    "{id:?}: graph lane contrast"
                );
            }
            for fill in [theme.diff.add_word, theme.diff.del_word] {
                for kind in [
                    Syntax::String,
                    Syntax::Comment,
                    Syntax::Keyword,
                    Syntax::Variable,
                ] {
                    check(theme.diff.syntax.color(kind), fill, 4.5);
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

// --- Crisp 16x16 inline SVG Icons ---

pub static ICON_BRANCH: Icon = Icon {
    name: "gs-branch",
    view: 16.0,
    body: r#"<path d="M5 3v10M5 3a1.5 1.5 0 1 0 0 3 1.5 1.5 0 0 0 0-3Zm0 10a1.5 1.5 0 1 0 0-3 1.5 1.5 0 0 0 0 3Zm6-8a1.5 1.5 0 1 0 0 3 1.5 1.5 0 0 0 0-3Zm0 3c0 3-6 2-6 5" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
};

pub static ICON_REMOTE: Icon = Icon {
    name: "gs-remote",
    view: 16.0,
    body: r#"<path d="M4.5 12h7.2a2.6 2.6 0 0 0 .3-5.18A3.8 3.8 0 0 0 4.6 5.8 2.8 2.8 0 0 0 4.5 12Z" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linejoin="round"/>"#,
};

pub static ICON_LAPTOP: Icon = Icon {
    name: "gs-laptop",
    view: 16.0,
    body: r#"<rect x="3" y="3.5" width="10" height="7" rx="1" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M1.5 12.5h13" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
};

pub static ICON_TAG: Icon = Icon {
    name: "gs-tag",
    view: 16.0,
    body: r#"<path d="M2.5 8.5V3.5a1 1 0 0 1 1-1h5l5 5-5 5-6-4Z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/><circle cx="5.5" cy="5.5" r="1" fill="currentColor"/>"#,
};

pub static ICON_STASH: Icon = Icon {
    name: "gs-stash",
    view: 16.0,
    body: r#"<path d="M1.5 8 4 3.5h8L14.5 8v4a.5.5 0 0 1-.5.5H2a.5.5 0 0 1-.5-.5V8Zm0 0h4l1 1.5h3l1-1.5h4" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" stroke-linecap="round"/>"#,
};

pub static ICON_WORKTREE: Icon = Icon {
    name: "gs-worktree",
    view: 16.0,
    body: r#"<path d="M8 2.5v11M8 5.5L4.5 8M8 7.5l3.5 2.5M4.5 3.5h7" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};

pub static ICON_SUBMODULE: Icon = Icon {
    name: "gs-submodule",
    view: 16.0,
    body: r#"<rect x="2.5" y="2.5" width="11" height="11" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.3"/><rect x="5.5" y="5.5" width="5" height="5" rx="0.5" fill="currentColor"/>"#,
};

pub static ICON_UNDO: Icon = Icon {
    name: "gs-undo",
    view: 16.0,
    body: r#"<path d="M6 4.5 2.5 8 6 11.5M3 8h6.5a4 4 0 1 1 0 8H7" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_REDO: Icon = Icon {
    name: "gs-redo",
    view: 16.0,
    body: r#"<path d="M10 4.5 13.5 8 10 11.5M13 8H6.5a4 4 0 1 0 0 8H9" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_FETCH: Icon = Icon {
    name: "gs-fetch",
    view: 16.0,
    body: r#"<path d="M8 2.5v8M5 8l3 3 3-3M2.5 13h11" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_PUSH: Icon = Icon {
    name: "gs-push",
    view: 16.0,
    body: r#"<path d="M8 10.5v-8M5 5.5 8 2.5l3 3M2.5 13h11" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_POP: Icon = Icon {
    name: "gs-pop",
    view: 16.0,
    body: r#"<path d="M3 10v2.5h10V10M8 2.5v6.5M5.5 5 8 2.5 10.5 5" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_SEARCH: Icon = Icon {
    name: "gs-search",
    view: 16.0,
    body: r#"<circle cx="7" cy="7" r="4.3" fill="none" stroke="currentColor" stroke-width="1.4"/><path d="m10.3 10.3 3.2 3.2" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>"#,
};

pub static ICON_CLOSE: Icon = Icon {
    name: "gs-close",
    view: 16.0,
    body: r#"<path d="m4.2 4.2 7.6 7.6m0-7.6-7.6 7.6" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>"#,
};

pub static ICON_PLUS: Icon = Icon {
    name: "gs-plus",
    view: 16.0,
    body: r#"<path d="M8 3.2v9.6M3.2 8h9.6" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>"#,
};

pub static ICON_SETTINGS: Icon = Icon {
    name: "gs-settings",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="2.3" fill="none" stroke="currentColor" stroke-width="1.35"/><path d="M8 1.8v1.6M8 12.6v1.6M1.8 8h1.6M12.6 8h1.6M3.6 3.6l1.1 1.1M11.3 11.3l1.1 1.1M12.4 3.6l-1.1 1.1M4.7 11.3l-1.1 1.1" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};

pub static ICON_CHEVRON_DOWN: Icon = Icon {
    name: "gs-chev-down",
    view: 16.0,
    body: r#"<path d="m4 6 4 4 4-4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_CHEVRON_RIGHT: Icon = Icon {
    name: "gs-chev-right",
    view: 16.0,
    body: r#"<path d="m6 4 4 4-4 4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_CHECK: Icon = Icon {
    name: "gs-check",
    view: 16.0,
    body: r#"<path d="m3.5 8.5 3 3 6-6.5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_COPY: Icon = Icon {
    name: "gs-copy",
    view: 16.0,
    body: r#"<rect x="5.5" y="5.5" width="7.5" height="8" rx="1" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M10.5 5.5V3.5a1 1 0 0 0-1-1h-6a1 1 0 0 0-1 1v7a1 1 0 0 0 1 1h2" fill="none" stroke="currentColor" stroke-width="1.3"/>"#,
};

pub static ICON_FOLDER: Icon = Icon {
    name: "gs-folder",
    view: 16.0,
    body: r#"<path d="M2 4.5a1 1 0 0 1 1-1h3.5l1.5 1.5H13a1 1 0 0 1 1 1v6.5a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1v-8Z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/>"#,
};

pub static ICON_SIGNATURE: Icon = Icon {
    name: "gs-signature",
    view: 16.0,
    body: r#"<path d="M8.5 14h-5V2h6l3 3v2M9.5 2v3h3M5.5 11h2m1 1 1.8 1.8 3.7-4" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_PENCIL: Icon = Icon {
    name: "gs-pencil",
    view: 16.0,
    body: r#"<path d="m10.8 2.8 2.4 2.4-7.2 7.2-3 .6.6-3 7.2-7.2Z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/>"#,
};

pub static ICON_TREE: Icon = Icon {
    name: "gs-tree",
    view: 16.0,
    body: r#"<path d="M3.5 3v10M3.5 6H9M3.5 11H9" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/><rect x="9.5" y="4.5" width="4" height="3" rx="0.5" fill="currentColor"/><rect x="9.5" y="9.5" width="4" height="3" rx="0.5" fill="currentColor"/>"#,
};

pub static ICON_LIST: Icon = Icon {
    name: "gs-list",
    view: 16.0,
    body: r#"<path d="M3 4.5h10M3 8h10M3 11.5h10" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
};

pub static ICON_SIDEBAR: Icon = Icon {
    name: "gs-sidebar",
    view: 16.0,
    body: r#"<rect x="2" y="3" width="12" height="10" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M6 3v10" stroke="currentColor" stroke-width="1.3"/>"#,
};

pub static ICON_SPLIT: Icon = Icon {
    name: "gs-split",
    view: 16.0,
    body: r#"<rect x="2" y="3" width="12" height="10" rx="1.2" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M8 3v10" stroke="currentColor" stroke-width="1.3"/>"#,
};

pub static ICON_HUNK: Icon = Icon {
    name: "gs-hunk",
    view: 16.0,
    body: r#"<rect x="2.5" y="2.5" width="11" height="4.2" rx="0.8" fill="none" stroke="currentColor" stroke-width="1.25"/><rect x="2.5" y="9.3" width="11" height="4.2" rx="0.8" fill="none" stroke="currentColor" stroke-width="1.25"/>"#,
};

pub static ICON_TRASH: Icon = Icon {
    name: "gs-trash",
    view: 16.0,
    body: r#"<path d="M3 4.5h10M6 4.5V3a.5.5 0 0 1 .5-.5h3a.5.5 0 0 1 .5.5v1.5M4.5 4.5l.6 8.5a1 1 0 0 0 1 .9h3.8a1 1 0 0 0 1-.9l.6-8.5M6.8 7v4.2M9.2 7v4.2" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_MINUS: Icon = Icon {
    name: "gs-minus",
    view: 16.0,
    body: r#"<path d="M3.2 8h9.6" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>"#,
};

pub static ICON_COMMIT: Icon = Icon {
    name: "gs-commit",
    view: 16.0,
    body: r#"<path d="M2 8h3.7M10.3 8H14" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/><circle cx="8" cy="8" r="2.3" fill="none" stroke="currentColor" stroke-width="1.4"/>"#,
};

pub static ICON_ARROW_UP: Icon = Icon {
    name: "gs-arrow-up",
    view: 16.0,
    body: r#"<path d="M8 12.5V3.5M4.5 7 8 3.5 11.5 7" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_ARROW_DOWN: Icon = Icon {
    name: "gs-arrow-down",
    view: 16.0,
    body: r#"<path d="M8 3.5v9M4.5 9 8 12.5 11.5 9" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_PILCROW: Icon = Icon {
    name: "gs-pilcrow",
    view: 16.0,
    body: r#"<path d="M10.5 3v10M8 3v10M10.5 3H6.8a2.6 2.6 0 0 0 0 5.2H8" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_WRAP: Icon = Icon {
    name: "gs-wrap",
    view: 16.0,
    body: r#"<path d="M2.5 4.2h11M2.5 8h8.2a2 2 0 1 1 0 4H8.2m1.8-1.8L8.2 12l1.8 1.8M2.5 11.8h3.5" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_SLIDERS: Icon = Icon {
    name: "gs-sliders",
    view: 16.0,
    body: r#"<path d="M2.5 4.2h4.2M9.8 4.2h3.7M2.5 8h1.7M7.3 8h6.2M2.5 11.8h6.2M11.8 11.8h1.7" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><circle cx="8.2" cy="4.2" r="1.5" fill="none" stroke="currentColor" stroke-width="1.35"/><circle cx="5.7" cy="8" r="1.5" fill="none" stroke="currentColor" stroke-width="1.35"/><circle cx="10.2" cy="11.8" r="1.5" fill="none" stroke="currentColor" stroke-width="1.35"/>"#,
};

pub static ICON_USER: Icon = Icon {
    name: "gs-user",
    view: 16.0,
    body: r#"<circle cx="8" cy="5.3" r="2.6" fill="none" stroke="currentColor" stroke-width="1.35"/><path d="M3.2 13.2a4.8 4.8 0 0 1 9.6 0" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};

pub static ICON_LAYERS: Icon = Icon {
    name: "gs-layers",
    view: 16.0,
    body: r#"<path d="M8 2.4 2.5 5.3 8 8.2l5.5-2.9L8 2.4ZM2.5 8.1 8 11l5.5-2.9M2.5 10.9 8 13.8l5.5-2.9" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_ALERT: Icon = Icon {
    name: "gs-alert",
    view: 16.0,
    body: r#"<path d="M8 2.6 1.8 13.2h12.4L8 2.6ZM8 6.4v3.4" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/><circle cx="8" cy="11.6" r="0.7" fill="currentColor"/>"#,
};

pub static ICON_GITHUB: Icon = Icon {
    name: "gs-github",
    view: 16.0,
    body: r#"<path d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27s1.36.09 2 .27c1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.01 8.01 0 0 0 16 8c0-4.42-3.58-8-8-8Z" fill="currentColor"/>"#,
};

pub static ICON_GITLAB: Icon = Icon {
    name: "gs-gitlab",
    view: 16.0,
    body: r#"<path d="M14.6 8.8 13.7 6l-1.3-3.9a.35.35 0 0 0-.66 0L10.4 6H5.6L4.26 2.1a.35.35 0 0 0-.66 0L2.3 6 1.4 8.8a.7.7 0 0 0 .25.78L8 14.2l6.35-4.62a.7.7 0 0 0 .25-.78Z" fill="currentColor"/>"#,
};

pub static ICON_EXTERNAL_LINK: Icon = Icon {
    name: "gs-external-link",
    view: 16.0,
    body: r#"<path d="M9.5 3h3.5v3.5M13 3 7.5 8.5M11.5 9v3a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V5.5a1 1 0 0 1 1-1h3" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
