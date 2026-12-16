//! Hostile input: deep nesting and huge tables must not overflow the stack or build unbounded
//! trees (a post can be 16 000 characters, all `>`).
use rustymatter_markdown::{Block, MAX_NESTING, MAX_TABLE_COLUMNS, MAX_TABLE_ROWS, parse, plain_text};

fn depth(blocks: &[Block]) -> usize {
    blocks
        .iter()
        .map(|b| match b {
            Block::Quote(inner) => 1 + depth(inner),
            Block::List { items, .. } => 1 + items.iter().map(|i| depth(&i.blocks)).max().unwrap_or(0),
            _ => 0,
        })
        .max()
        .unwrap_or(0)
}

/// Runs on a thread with the UI thread's 8 MB stack, like the app.
fn on_ui_sized_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new().stack_size(8 << 20).spawn(f).unwrap().join().unwrap();
}

#[test]
fn deep_quotes_are_flattened() {
    on_ui_sized_stack(|| {
        let src = format!("{}deep", ">".repeat(16_000));
        let doc = parse(&src);
        assert!(depth(&doc.blocks) <= MAX_NESTING, "depth {}", depth(&doc.blocks));
        assert!(plain_text(&src).contains("deep"));
    });
}

#[test]
fn deep_lists_are_flattened() {
    on_ui_sized_stack(|| {
        let mut src = String::new();
        for i in 0..3000 {
            src.push_str(&" ".repeat(i * 2));
            src.push_str("- item\n");
        }
        let doc = parse(&src);
        assert!(depth(&doc.blocks) <= MAX_NESTING, "depth {}", depth(&doc.blocks));
        // The text is kept, only the nesting goes.
        assert!(plain_text(&src).matches("item").count() >= 3000);
    });
}

#[test]
fn mixed_nesting_keeps_shallow_structure() {
    let doc = parse("> quote\n> - item\n>   > inner");
    assert_eq!(depth(&doc.blocks), 3);
}

#[test]
fn huge_tables_are_capped() {
    let mut src = String::from("| a | b |\n|---|---|\n");
    for i in 0..5000 {
        src.push_str(&format!("| {i} | x |\n"));
    }
    let doc = parse(&src);
    let rows = doc.blocks.iter().find_map(|b| match b {
        Block::Table { rows, .. } => Some(rows.len()),
        _ => None,
    });
    assert_eq!(rows, Some(MAX_TABLE_ROWS));
    assert!(plain_text(&src).contains("4700 more rows not shown"), "the cut is said");
}

#[test]
fn wide_tables_are_capped() {
    let cols = 500;
    let src = format!("|{}\n|{}\n|{}\n", " h |".repeat(cols), "---|".repeat(cols), " c |".repeat(cols));
    let doc = parse(&src);
    let (head, row) = doc
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Table { head, rows, .. } => Some((head.len(), rows[0].len())),
            _ => None,
        })
        .unwrap();
    assert!(head <= MAX_TABLE_COLUMNS && row <= MAX_TABLE_COLUMNS, "{head} {row}");
}

#[test]
fn deep_inline_nesting_is_flattened() {
    on_ui_sized_stack(|| {
        let src = format!("{}x{}", "*a _b ".repeat(4000), "_ *".repeat(4000));
        let _ = parse(&src);
        assert!(plain_text(&src).contains('x'));
        let links = format!("{}x{}", "[".repeat(5000), "](https://example.test)".repeat(5000));
        let _ = plain_text(&links);
    });
}
