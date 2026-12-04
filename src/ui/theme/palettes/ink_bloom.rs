use super::{PatchSpec, SyntaxSpec, ThemeSpec, TunedArgs, tuned};

pub(super) fn palette(light: bool) -> ThemeSpec {
    let tone = |dark, bright| if light { bright } else { dark };

    let canvas = tone(0x17161f, 0xe3dde6);
    let chrome = tone(0x201d2b, 0xd3cad9);
    let panel = tone(0x242031, 0xdad2df);
    let elevated = tone(0x2b2838, 0xc8bcd1);
    let text = tone(0xf0e5f4, 0x3a2844);
    let dim = tone(0xcabbda, 0x553b61);
    let muted = tone(0xb7a6c4, 0x5d4569);
    let emphasis = tone(0xfff1fa, 0x351c3d);
    let pink = tone(0xff96d0, 0x811b54);
    let violet = tone(0xd3b0ff, 0x572b8a);
    let seafoam = tone(0xa5e0dc, 0x21585b);
    let peach = tone(0xffcc9a, 0x723b13);
    let green = tone(0xa0dfb9, 0x1f533c);
    let red = tone(0xff9a94, 0x7d3540);
    let blue = tone(0xaacaee, 0x264f7c);
    let outline = tone(0xb888ae, 0x794665);
    let selected = tone(0x52304b, 0xe9b9d6);
    let branch = tone(0x432c59, 0xdec8ee);
    let remote = tone(0x263d43, 0xc3dedf);
    let tag = tone(0x4a302c, 0xeed2b9);
    let add = tone(0x213a34, 0xcde2d7);
    let delete = tone(0x442833, 0xefd0d6);
    let add_word = tone(0x2d493c, 0xaecebd);
    let del_word = tone(0x583743, 0xe2b9c3);

    let mut spec = tuned(TunedArgs {
        inset: canvas,
        titlebar: chrome,
        tab_active: elevated,
        tab_hover: tone(0x272333, 0xcec2d5),
        toolbar: chrome,
        panel,
        canvas,
        elevated,
        border: tone(0x393246, 0xbaafc3),
        border_strong: tone(0x766080, 0x8e779b),
        control_border: outline,
        focus: pink,
        text,
        dim,
        muted,
        emphasis,
        disabled: tone(0x807087, 0x7b6883),
        message: text,
        accent: pink,
        row_hover: tone(0x30263a, 0xd7c7dc),
        row_selected: selected,
        selected_hover: tone(0x623752, 0xe2adce),
        head_bg: tone(0x653555, 0xf1c6df),
        head_border: pink,
        head_mark: pink,
        head_text: pink,
        branch_active_bg: selected,
        branch_active_fg: pink,
        remote_bg: remote,
        remote_fg: seafoam,
        remote_border: seafoam,
        tag_bg: tag,
        tag_fg: peach,
        stash_fg: violet,
        cyan: pink,
        blue,
        green,
        amber: peach,
        red,
        danger_cta: tone(0x963c49, 0x87343f),
        danger_cta_hover: tone(0xa34550, 0x742a37),
        commit_cta: tone(0x27634c, 0x2b624c),
        commit_hover: tone(0x316f56, 0x22523f),
        waiting_bg: add,
        waiting_border: green,
        waiting_text: green,
        waiting_hover: add_word,
        stage: PatchSpec {
            bg: add,
            border: green,
            hover: add_word,
            spinner: green,
        },
        unstage: PatchSpec {
            bg: delete,
            border: red,
            hover: del_word,
            spinner: red,
        },
        add_bg: add,
        add_word,
        add_mark: green,
        del_bg: delete,
        del_word,
        del_mark: red,
        search_bg: elevated,
        search_border: outline,
        search_field: canvas,
        wip_input: panel,
        ribbon_opacity: if light { [0.07, 0.16] } else { [0.06, 0.19] },
        lanes: [
            pink,
            violet,
            seafoam,
            peach,
            blue,
            tone(0xff9a94, 0x8c3743),
            tone(0xc9dba3, 0x4c571c),
            tone(0xf0bdde, 0x6a416b),
        ],
        authors: if light {
            [0xc9a8d7, 0xd2bce3, 0xb4d0d0, 0xe1bace, 0xbecce0, 0xe1c4ad]
        } else {
            [0x633d69, 0x4a315c, 0x314b50, 0x593a45, 0x354660, 0x543b32]
        },
        syntax: SyntaxSpec {
            keyword: violet,
            string: tone(0xb8e0ae, 0x234b27),
            number: tone(0xffc9a0, 0x673708),
            comment: tone(0xbfaeca, 0x503b59),
            type_: tone(0xa5e0dc, 0x154e52),
            function: tone(0xc1d4ff, 0x29406d),
            property: tone(0xf5b8df, 0x6d2557),
            punctuation: dim,
            operator: violet,
            variable: text,
            attribute: peach,
            regex: tone(0xffbad2, 0x6d2d50),
            heading: pink,
            link: blue,
        },
    });
    spec.text.file_path = Some([tone(0xbda9c5, 0x62455f), emphasis]);
    spec.selection.edge = Some(pink);
    spec.refs.local = Some([branch, violet]);
    spec.refs.remote_connector = Some(seafoam);
    spec.graph.branch_diamonds = true;
    spec
}
