use super::*;

fn text(s: &str) -> Inline {
    Inline::Text(s.into())
}
fn mention(s: &str) -> Inline {
    Inline::Mention(s.into())
}
fn emoji_of(name: &str, unicode: &str) -> Inline {
    Inline::Emoji {
        name: name.into(),
        unicode: Some(unicode.into()),
    }
}
fn link(url: &str, shown: &str) -> Inline {
    Inline::Link {
        url: url.into(),
        title: None,
        content: vec![text(shown)],
    }
}
/// The inlines of a message that is one paragraph.
fn para(src: &str) -> Vec<Inline> {
    match parse(src).blocks.as_slice() {
        [Block::Paragraph(content)] => content.clone(),
        other => panic!("expected one paragraph for {src:?}, got {other:?}"),
    }
}

#[test]
fn plain_paragraphs_and_breaks() {
    assert_eq!(para("hello"), vec![text("hello")]);
    assert_eq!(parse("").blocks, vec![]);
    assert_eq!(parse("  \n\n ").blocks, vec![]);
    // A single newline is a line break in Mattermost.
    assert_eq!(
        para("one\ntwo"),
        vec![text("one"), Inline::SoftBreak, text("two")]
    );
    assert_eq!(
        para("one  \ntwo"),
        vec![text("one"), Inline::HardBreak, text("two")]
    );
    assert_eq!(
        parse("one\n\ntwo").blocks,
        vec![
            Block::Paragraph(vec![text("one")]),
            Block::Paragraph(vec![text("two")])
        ]
    );
}

#[test]
fn emphasis() {
    assert_eq!(
        para("**b** *i* _i2_ ~~s~~ `c`"),
        vec![
            Inline::Bold(vec![text("b")]),
            text(" "),
            Inline::Italic(vec![text("i")]),
            text(" "),
            Inline::Italic(vec![text("i2")]),
            text(" "),
            Inline::Strike(vec![text("s")]),
            text(" "),
            Inline::Code("c".into()),
        ]
    );
    assert_eq!(
        para("***both***"),
        vec![Inline::Italic(vec![Inline::Bold(vec![text("both")])])]
    );
    // Underscores inside words are literal.
    assert_eq!(para("snake_case_name"), vec![text("snake_case_name")]);
}

#[test]
fn single_tilde_is_not_strikethrough() {
    // The tildes survive; `~a` is then a channel link candidate like any other.
    assert_eq!(
        para("~a~"),
        vec![Inline::ChannelLink("a".into()), text("~")]
    );
    assert_eq!(para("x ~ y ~ z"), vec![text("x ~ y ~ z")]);
    assert_eq!(
        para("about ~5 and ~10 minutes"),
        vec![text("about ~5 and ~10 minutes")]
    );
    assert_eq!(para("~~gone~~"), vec![Inline::Strike(vec![text("gone")])]);
    // Two channel links in one line must not strike the text between them.
    assert_eq!(
        para("~town-square and ~off-topic~"),
        vec![
            Inline::ChannelLink("town-square".into()),
            text(" and "),
            Inline::ChannelLink("off-topic".into()),
            text("~"),
        ]
    );
}

#[test]
fn mentions() {
    assert_eq!(para("@alex"), vec![mention("alex")]);
    assert_eq!(
        para("hi @alex, ok"),
        vec![text("hi "), mention("alex"), text(", ok")]
    );
    assert_eq!(
        para("hi @alex."),
        vec![text("hi "), mention("alex"), text(".")]
    );
    assert_eq!(para("(@alex)"), vec![text("("), mention("alex"), text(")")]);
    assert_eq!(
        para("@jan.de-vries_2!"),
        vec![mention("jan.de-vries_2"), text("!")]
    );
    assert_eq!(para("@a"), vec![mention("a")]);
    assert_eq!(para("@alex..."), vec![mention("alex"), text("...")]);
    assert_eq!(para("@alex-"), vec![mention("alex"), text("-")]);
    assert_eq!(
        para("@all @channel @here"),
        vec![
            mention("all"),
            text(" "),
            mention("channel"),
            text(" "),
            mention("here")
        ]
    );
    assert_eq!(para("**@alex**"), vec![Inline::Bold(vec![mention("alex")])]);
    assert_eq!(
        para("*x* @alex"),
        vec![Inline::Italic(vec![text("x")]), text(" "), mention("alex")]
    );
    assert_eq!(
        para("one\n@alex"),
        vec![text("one"), Inline::SoftBreak, mention("alex")]
    );
    assert_eq!(para("@Alex"), vec![mention("Alex")]);
}

#[test]
fn things_that_are_not_mentions() {
    // Emails, doubled @, paths, lone @, punctuation-only names.
    assert_eq!(
        para("mail alex@example.com now"),
        vec![text("mail alex@example.com now")]
    );
    assert_eq!(para("@@alex"), vec![text("@@alex")]);
    assert_eq!(para("a/@alex"), vec![text("a/@alex")]);
    assert_eq!(para("@ alex"), vec![text("@ alex")]);
    assert_eq!(para("@-x"), vec![text("@-x")]);
    assert_eq!(para("x_@alex"), vec![text("x_@alex")]);
    assert_eq!(para("é@alex"), vec![text("é@alex")]);
}

#[test]
fn code_is_never_postprocessed() {
    assert_eq!(
        para("`@alex :tada: #tag https://x.io ~town`"),
        vec![Inline::Code("@alex :tada: #tag https://x.io ~town".into())]
    );
    assert_eq!(
        parse("```\n@alex :tada:\n```").blocks,
        vec![Block::CodeBlock {
            lang: None,
            code: "@alex :tada:".into()
        }]
    );
    assert_eq!(
        parse("    @alex :tada:").blocks,
        vec![Block::CodeBlock {
            lang: None,
            code: "@alex :tada:".into()
        }]
    );
    // Right after a code span a mention still works when separated.
    assert_eq!(
        para("`x` @alex"),
        vec![Inline::Code("x".into()), text(" "), mention("alex")]
    );
}

#[test]
fn emoji_shortcodes() {
    assert_eq!(para(":tada:"), vec![emoji_of("tada", "🎉")]);
    assert_eq!(para(":+1:"), vec![emoji_of("+1", "👍")]);
    assert_eq!(
        para(":-1: :thumbsup:"),
        vec![emoji_of("-1", "👎"), text(" "), emoji_of("thumbsup", "👍")]
    );
    assert_eq!(
        para("nice :white_check_mark:!"),
        vec![text("nice "), emoji_of("white_check_mark", "✅"), text("!")]
    );
    assert_eq!(
        para(":tada::tada:"),
        vec![emoji_of("tada", "🎉"), emoji_of("tada", "🎉")]
    );
    // Skin tones.
    assert_eq!(
        para(":+1_medium_skin_tone:"),
        vec![emoji_of("+1_medium_skin_tone", "👍🏽")]
    );
    assert_eq!(
        para(":wave_dark_skin_tone:"),
        vec![emoji_of("wave_dark_skin_tone", "👋🏿")]
    );
    // Unknown names may be custom emoji: kept as a token without unicode.
    assert_eq!(
        para(":party_parrot:"),
        vec![Inline::Emoji {
            name: "party_parrot".into(),
            unicode: None
        }]
    );
    // Not emoji: glued to words, times, empty, spaces.
    assert_eq!(para("10:30:45"), vec![text("10:30:45")]);
    assert_eq!(para("a:tada:"), vec![text("a:tada:")]);
    assert_eq!(para(":tada:b"), vec![text(":tada:b")]);
    assert_eq!(para("::"), vec![text("::")]);
    assert_eq!(para(": tada :"), vec![text(": tada :")]);
    assert_eq!(para("key: value: other"), vec![text("key: value: other")]);
    // Inside emphasis and link text.
    assert_eq!(
        para("**:tada:**"),
        vec![Inline::Bold(vec![emoji_of("tada", "🎉")])]
    );
    assert_eq!(
        para("[go :tada:](https://x.io)"),
        vec![Inline::Link {
            url: "https://x.io".into(),
            title: None,
            content: vec![text("go "), emoji_of("tada", "🎉")],
        }]
    );
}

#[test]
fn bare_urls() {
    assert_eq!(
        para("https://example.com"),
        vec![link("https://example.com", "https://example.com")]
    );
    assert_eq!(
        para("see https://example.com/a?b=c#d now"),
        vec![
            text("see "),
            link("https://example.com/a?b=c#d", "https://example.com/a?b=c#d"),
            text(" now"),
        ]
    );
    // Trailing punctuation is not part of the link.
    assert_eq!(
        para("go to https://example.com."),
        vec![
            text("go to "),
            link("https://example.com", "https://example.com"),
            text(".")
        ]
    );
    assert_eq!(
        para("https://example.com, ok?"),
        vec![
            link("https://example.com", "https://example.com"),
            text(", ok?")
        ]
    );
    assert_eq!(
        para("(https://example.com)"),
        vec![
            text("("),
            link("https://example.com", "https://example.com"),
            text(")")
        ]
    );
    // Balanced parentheses belong to the URL.
    let wiki = "https://en.wikipedia.org/wiki/Rust_(programming_language)";
    assert_eq!(para(wiki), vec![link(wiki, wiki)]);
    assert_eq!(
        para(&format!("({wiki})")),
        vec![text("("), link(wiki, wiki), text(")")]
    );
    assert_eq!(
        para(&format!("see {wiki}.")),
        vec![text("see "), link(wiki, wiki), text(".")]
    );
    // www. gets a scheme; other schemes.
    assert_eq!(
        para("www.example.com/x"),
        vec![link("http://www.example.com/x", "www.example.com/x")]
    );
    assert_eq!(
        para("HTTP://EXAMPLE.COM"),
        vec![link("HTTP://EXAMPLE.COM", "HTTP://EXAMPLE.COM")]
    );
    assert_eq!(
        para("ftp://files.example.com/a"),
        vec![link(
            "ftp://files.example.com/a",
            "ftp://files.example.com/a"
        )]
    );
    // An @ or # inside a URL is not a mention or hashtag.
    let url = "https://example.com/@alex/status#top";
    assert_eq!(para(url), vec![link(url, url)]);
    // Not URLs.
    assert_eq!(para("http://"), vec![text("http://")]);
    assert_eq!(para("www."), vec![text("www.")]);
    assert_eq!(
        para("xhttps://example.com"),
        vec![text("xhttps://example.com")]
    );
    assert_eq!(para("https www ftp"), vec![text("https www ftp")]);
}

#[test]
fn markdown_links_and_images() {
    assert_eq!(
        para("[text](https://x.io \"T\")"),
        vec![Inline::Link {
            url: "https://x.io".into(),
            title: Some("T".into()),
            content: vec![text("text")],
        }]
    );
    // Link text is not linkified or mention-scanned again.
    assert_eq!(
        para("[https://a.io @alex](https://b.io)"),
        vec![Inline::Link {
            url: "https://b.io".into(),
            title: None,
            content: vec![text("https://a.io @alex")],
        }]
    );
    assert_eq!(
        para("<https://x.io>"),
        vec![link("https://x.io", "https://x.io")]
    );
    assert_eq!(
        para("![a **b**](https://x.io/i.png)"),
        vec![Inline::Image {
            url: "https://x.io/i.png".into(),
            alt: "a b".into()
        }]
    );
}

#[test]
fn channel_links_and_hashtags() {
    assert_eq!(
        para("~town-square"),
        vec![Inline::ChannelLink("town-square".into())]
    );
    assert_eq!(
        para("in ~off_topic."),
        vec![
            text("in "),
            Inline::ChannelLink("off_topic".into()),
            text(".")
        ]
    );
    assert_eq!(para("a~b"), vec![text("a~b")]);
    assert_eq!(para("~/code"), vec![text("~/code")]);
    assert_eq!(para("~ x"), vec![text("~ x")]);

    assert_eq!(para("#release"), vec![Inline::Hashtag("release".into())]);
    assert_eq!(
        para("see #release-2.1, ok"),
        vec![
            text("see "),
            Inline::Hashtag("release-2.1".into()),
            text(", ok")
        ]
    );
    assert_eq!(
        para("(#bug)"),
        vec![text("("), Inline::Hashtag("bug".into()), text(")")]
    );
    // Too short, numeric, glued.
    assert_eq!(para("#ab"), vec![text("#ab")]);
    assert_eq!(para("issue #123"), vec![text("issue #123")]);
    assert_eq!(para("a#tag"), vec![text("a#tag")]);
    assert_eq!(
        para("#überfällig"),
        vec![Inline::Hashtag("überfällig".into())]
    );
}

#[test]
fn headings_rules_quotes() {
    assert_eq!(
        parse("# Title\n## Sub *x*\n---").blocks,
        vec![
            Block::Heading {
                level: 1,
                content: vec![text("Title")]
            },
            Block::Heading {
                level: 2,
                content: vec![text("Sub "), Inline::Italic(vec![text("x")])]
            },
            Block::Rule,
        ]
    );
    // `#tag` without a space is a hashtag, not a heading.
    assert_eq!(para("#heading"), vec![Inline::Hashtag("heading".into())]);
    assert_eq!(
        parse("> quoted @alex\n> more\n\nafter").blocks,
        vec![
            Block::Quote(vec![Block::Paragraph(vec![
                text("quoted "),
                mention("alex"),
                Inline::SoftBreak,
                text("more")
            ])]),
            Block::Paragraph(vec![text("after")]),
        ]
    );
    assert_eq!(
        parse("> a\n>\n> > b").blocks,
        vec![Block::Quote(vec![
            Block::Paragraph(vec![text("a")]),
            Block::Quote(vec![Block::Paragraph(vec![text("b")])]),
        ])]
    );
}

#[test]
fn code_blocks() {
    assert_eq!(
        parse("```rust\nfn main() {}\n\nlet x = 1;\n```").blocks,
        vec![Block::CodeBlock {
            lang: Some("rust".into()),
            code: "fn main() {}\n\nlet x = 1;".into(),
        }]
    );
    assert_eq!(
        parse("```js title=x\n1\n```").blocks,
        vec![Block::CodeBlock {
            lang: Some("js".into()),
            code: "1".into()
        }]
    );
    assert_eq!(
        parse("```\n```").blocks,
        vec![Block::CodeBlock {
            lang: None,
            code: String::new()
        }]
    );
    // An unclosed fence runs to the end.
    assert_eq!(
        parse("```\nabc").blocks,
        vec![Block::CodeBlock {
            lang: None,
            code: "abc".into()
        }]
    );
    assert_eq!(
        parse("text\n```\ncode\n```\nmore").blocks,
        vec![
            Block::Paragraph(vec![text("text")]),
            Block::CodeBlock {
                lang: None,
                code: "code".into()
            },
            Block::Paragraph(vec![text("more")]),
        ]
    );
}

#[test]
fn lists() {
    let item = |s: &str| ListItem {
        checked: None,
        blocks: vec![Block::Paragraph(vec![text(s)])],
    };
    assert_eq!(
        parse("- a\n- b").blocks,
        vec![Block::List {
            ordered: false,
            start: 1,
            items: vec![item("a"), item("b")]
        }]
    );
    assert_eq!(
        parse("3. a\n4. b").blocks,
        vec![Block::List {
            ordered: true,
            start: 3,
            items: vec![item("a"), item("b")]
        }]
    );
    // Loose lists look the same.
    assert_eq!(
        parse("- a\n\n- b").blocks,
        vec![Block::List {
            ordered: false,
            start: 1,
            items: vec![item("a"), item("b")]
        }]
    );
    // Task lists.
    assert_eq!(
        parse("- [ ] todo\n- [x] done @alex").blocks,
        vec![Block::List {
            ordered: false,
            start: 1,
            items: vec![
                ListItem {
                    checked: Some(false),
                    blocks: vec![Block::Paragraph(vec![text("todo")])]
                },
                ListItem {
                    checked: Some(true),
                    blocks: vec![Block::Paragraph(vec![text("done "), mention("alex")])]
                },
            ],
        }]
    );
}

#[test]
fn nested_lists() {
    let doc = parse("- a\n  - a1\n  - a2\n    1. deep\n- b\n\n  para in b\n\n  ```\n  code\n  ```");
    let nested_deep = Block::List {
        ordered: true,
        start: 1,
        items: vec![ListItem {
            checked: None,
            blocks: vec![Block::Paragraph(vec![text("deep")])],
        }],
    };
    let nested = Block::List {
        ordered: false,
        start: 1,
        items: vec![
            ListItem {
                checked: None,
                blocks: vec![Block::Paragraph(vec![text("a1")])],
            },
            ListItem {
                checked: None,
                blocks: vec![Block::Paragraph(vec![text("a2")]), nested_deep],
            },
        ],
    };
    assert_eq!(
        doc.blocks,
        vec![Block::List {
            ordered: false,
            start: 1,
            items: vec![
                ListItem {
                    checked: None,
                    blocks: vec![Block::Paragraph(vec![text("a")]), nested]
                },
                ListItem {
                    checked: None,
                    blocks: vec![
                        Block::Paragraph(vec![text("b")]),
                        Block::Paragraph(vec![text("para in b")]),
                        Block::CodeBlock {
                            lang: None,
                            code: "code".into()
                        },
                    ],
                },
            ],
        }]
    );
}

#[test]
fn tables() {
    let doc =
        parse("| Name | Count | Note |\n|:--|--:|:-:|\n| **a** | 1 | @alex |\n| b | 2 | `x` |");
    assert_eq!(
        doc.blocks,
        vec![Block::Table {
            align: vec![Align::Left, Align::Right, Align::Center],
            head: vec![vec![text("Name")], vec![text("Count")], vec![text("Note")]],
            rows: vec![
                vec![
                    vec![Inline::Bold(vec![text("a")])],
                    vec![text("1")],
                    vec![mention("alex")]
                ],
                vec![
                    vec![text("b")],
                    vec![text("2")],
                    vec![Inline::Code("x".into())]
                ],
            ],
        }]
    );
    let doc = parse("a | b\n--|--\n1 | 2\n\nafter");
    assert!(
        matches!(&doc.blocks[0], Block::Table { align, rows, .. } if align == &[Align::None, Align::None] && rows.len() == 1)
    );
    assert_eq!(doc.blocks[1], Block::Paragraph(vec![text("after")]));
}

#[test]
fn html_is_text() {
    assert_eq!(
        para("a <b>bold</b> <script>x</script>"),
        vec![text("a <b>bold</b> <script>x</script>")]
    );
    assert_eq!(
        parse("<div>\nhi @alex\n</div>").blocks,
        vec![Block::Paragraph(vec![
            text("<div>"),
            Inline::SoftBreak,
            text("hi "),
            mention("alex"),
            Inline::SoftBreak,
            text("</div>"),
        ])]
    );
    assert_eq!(
        para("1 < 2 && 3 > 2 &amp; x"),
        vec![text("1 < 2 && 3 > 2 & x")]
    );
}

#[test]
fn plain_text_output() {
    assert_eq!(
        plain_text("**Hi** @alex, see [docs](https://x.io) :tada: `code`"),
        "Hi @alex, see docs 🎉 code"
    );
    assert_eq!(plain_text("# Title\n\ntext\nmore"), "Title\ntext\nmore");
    assert_eq!(plain_text("- a\n- b\n\n1. x\n2. y"), "• a\n• b\n1. x\n2. y");
    assert_eq!(plain_text("- [x] done\n- [ ] todo"), "☑ done\n☐ todo");
    assert_eq!(plain_text("> quote\n\n```js\nlet a;\n```"), "quote\nlet a;");
    assert_eq!(plain_text("| a | b |\n|--|--|\n| 1 | 2 |"), "a | b\n1 | 2");
    assert_eq!(
        plain_text("![alt text](https://x.io/i.png) ~town #tag :custom_one:"),
        "alt text ~town #tag :custom_one:"
    );
    assert_eq!(plain_text("https://example.com."), "https://example.com.");
    assert_eq!(plain_text(""), "");
    assert_eq!(plain_text("---"), "");
}

#[test]
fn emoji_only_messages() {
    assert_eq!(is_emoji_only(&parse(":tada:")), Some(1));
    assert_eq!(
        is_emoji_only(&parse(":tada: :+1:  :wave_light_skin_tone:")),
        Some(3)
    );
    assert_eq!(is_emoji_only(&parse("🎉")), Some(1));
    assert_eq!(is_emoji_only(&parse("🎉👍🏽 🇳🇱\n👨‍💻 :heart:")), Some(5));
    assert_eq!(is_emoji_only(&parse("❤️")), Some(1));
    assert_eq!(is_emoji_only(&parse("🎉 yes")), None);
    assert_eq!(is_emoji_only(&parse("x :tada:")), None);
    assert_eq!(is_emoji_only(&parse("")), None);
    assert_eq!(is_emoji_only(&parse("   ")), None);
    assert_eq!(
        is_emoji_only(&parse(":tada:\n\n:tada:")),
        None,
        "two paragraphs"
    );
    assert_eq!(is_emoji_only(&parse("**:tada:**")), None);
    assert_eq!(is_emoji_only(&parse("`:tada:`")), None);
    assert_eq!(is_emoji_only(&parse("123")), None);
    // Custom emoji only count when the app knows them.
    let doc = parse(":party_parrot: :tada:");
    assert_eq!(is_emoji_only(&doc), None);
    assert_eq!(
        is_emoji_only_with(&doc, |name| name == "party_parrot"),
        Some(2)
    );
}

#[test]
fn jumbo_emoji() {
    let none = |_: &str| false;
    let jumbo = |src: &str| is_jumbo(&parse(src), |name| name == "partyparrot");
    // One emoji, by character or shortcode.
    assert!(jumbo("🍩"));
    assert!(jumbo(":doughnut:"));
    // Several, with spaces and line breaks.
    assert!(jumbo("🍩 🎉 👍"));
    assert!(jumbo("  🍩  :tada:\n👍  "));
    // Skin tones and ZWJ sequences count as one emoji each.
    assert!(jumbo("👍🏽"));
    assert!(jumbo("👨‍👩‍👧‍👦"));
    assert_eq!(is_emoji_only(&parse("👍🏽👨‍👩‍👧‍👦 🧑🏿‍💻")), Some(3));
    // Flags.
    assert!(jumbo("🇳🇱"));
    assert!(jumbo("🏳️‍🌈 🇯🇵"));
    // Custom emoji the server knows; unknown `:names:` are text.
    assert!(jumbo(":partyparrot:"));
    assert!(jumbo(":partyparrot: 🍩 :partyparrot:"));
    assert!(!jumbo(":nosuchemoji:"));
    assert!(!is_jumbo(&parse(":partyparrot:"), none));
    // Any other text rules it out.
    assert!(!jumbo("hi 🍩"));
    assert!(!jumbo("🍩!"));
    assert!(!jumbo("🍩 @kai"));
    assert!(!jumbo("**🍩**"));
    assert!(!jumbo("[🍩](https://example.com)"));
    // Up to 27 emoji; 28 or more are text-sized.
    assert!(jumbo(&"🍩".repeat(27)));
    assert!(jumbo(&vec!["🍩"; 27].join(" ")));
    assert!(!jumbo(&"🍩".repeat(28)));
    assert!(!jumbo(&":tada: ".repeat(40)));
    // Code spans and blocks are never jumbo.
    assert!(!jumbo("`🍩`"));
    assert!(!jumbo("```\n🍩\n```"));
    assert!(!jumbo("    🍩"));
    // Digits and punctuation are emoji-capable characters, not emoji.
    for src in ["1", "42", "#", "*", "!", "?", "...", "-", "1 2 3", "# 1", "©", "™", "↔", "❤"] {
        assert!(!jumbo(src), "{src:?} must not be jumbo");
    }
    // ... unless they are written as emoji.
    assert!(jumbo("1️⃣ #️⃣"));
    assert!(jumbo("❤️ ©️"));
    assert!(jumbo("⚡ ✅ ⭐"));
    // Quotes, lists and headings keep their own layout.
    assert!(!jumbo("> 🍩"));
    assert!(!jumbo("- 🍩"));
    assert!(!jumbo("# 🍩"));
    // Nothing at all.
    assert!(!jumbo(""));
    assert!(!jumbo("   "));
}

#[test]
fn messy_input_does_not_panic() {
    for src in [
        "**unclosed",
        "*",
        "~~",
        "~",
        "@",
        "#",
        ":",
        "::::",
        "[x](",
        "![",
        "```",
        "> ",
        "- ",
        "1. ",
        "|",
        "| a |\n|",
        "<",
        "<!--",
        "\\",
        "a\\\nb",
        "\u{0}",
        "@@@",
        ":::tada:::",
        "https://",
        "www..",
        "🎉:",
        "~~~",
        "~~~\nx",
        "- [ ]",
        "- [x] ",
        "\t\t",
        "é@",
        "#é",
        "> - > - x",
        "[a](b \"c",
        "***a** b*",
        "a  \n",
        "\n\n\n",
        "<a href=\"x\">@alex</a>",
    ] {
        let doc = parse(src);
        let _ = plain_text(src);
        let _ = is_emoji_only(&doc);
    }
    // Every prefix of a busy message parses.
    let busy = "# T\n- [x] **a** @b :tada: https://x.io/(y) ~c #tag\n\n| a | b |\n|--|--|\n| `c` | ~~d~~ |\n\n```rs\nx\n```\n> q 👍🏽";
    for (index, _) in busy.char_indices() {
        let _ = parse(&busy[..index]);
    }
}

#[test]
fn emoji_used_in_a_message() {
    let custom = |n: &str| n == "parrot";
    let used = |src: &str| emoji_used(&parse(src), custom);
    assert_eq!(used("ship it :rocket: 🎉 :parrot: :nope: :thumbsup:"), ["rocket", "tada", "parrot", "thumbsup"]);
    assert_eq!(used("👍🏽 and ❤️, © isn't one"), ["+1_medium_skin_tone", "heart"]);
    assert_eq!(used("> **:fire:** in a [link 🚀](https://x.test)\n\n- item :eyes:"), ["fire", "rocket", "eyes"]);
    assert!(used("`:fire:` and\n\n```\n🎉\n```").is_empty());
    assert!(used("at 10:30:45").is_empty());
}
