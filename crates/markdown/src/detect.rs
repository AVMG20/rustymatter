//! Guesses the language of a code snippet, for the tag of a new fenced block.
//!
//! Plain heuristics that prefer no answer to a wrong one: a block without a tag still reads fine.

/// How sure a language must be: one distinctive marker, or two ordinary ones.
const ENOUGH: u32 = 2;

/// Only the start of a long paste is looked at.
const MAX_LINES: usize = 200;

/// (language, line starts, text anywhere in a line). Each marker counts once, with its weight.
type Rules = (&'static str, &'static [(&'static str, u32)], &'static [(&'static str, u32)]);

const RULES: &[Rules] = &[
    (
        "php",
        &[("$this->", 2), ("namespace App", 1), ("public function ", 2), ("private function ", 2), ("protected function ", 2), ("foreach (", 1), ("echo $", 1), ("use Illuminate\\", 2)],
        &[("$this->", 2), (" as $", 1), ("function ($", 1), ("array(", 1)],
    ),
    (
        "rust",
        &[("fn ", 1), ("pub fn ", 2), ("let mut ", 2), ("impl ", 1), ("impl<", 2), ("use std::", 2), ("use crate::", 2), ("#[derive(", 2), ("pub struct ", 2), ("match ", 1), ("mod ", 1)],
        &[("println!(", 2), (" -> ", 1), ("&mut ", 1), (".unwrap()", 1), ("::new(", 1), ("vec![", 2), ("&str", 1)],
    ),
    (
        "python",
        &[("elif ", 2), ("from __future__", 2), ("if __name__ ==", 2), ("@staticmethod", 2), ("except ", 1), ("async def ", 2)],
        &[("self.", 1), ("print(f\"", 2), ("print(f'", 2), (" is None", 1), (" is not None", 1)],
    ),
    (
        "typescript",
        &[("interface ", 1), ("export interface ", 2), ("export type ", 2), ("import type ", 2)],
        &[(": string", 2), (": number", 2), (": boolean", 2), (": Promise<", 2), (" as const", 2)],
    ),
    (
        "javascript",
        &[("const ", 1), ("let ", 1), ("function ", 1), ("async function ", 2), ("export default ", 2), ("export const ", 2), ("module.exports", 2), ("document.", 1), ("window.", 1)],
        &[("console.log(", 2), (" => ", 1), ("=> {", 1), (" === ", 1), (" !== ", 1), ("require('", 1), ("require(\"", 1), ("await ", 1), ("document.querySelector", 2), ("document.getElementById", 2)],
    ),
    (
        "go",
        &[("package main", 2), ("func (", 2), ("func main()", 2), ("func ", 1), ("defer ", 1), ("import (", 1)],
        &[(" := ", 1), ("fmt.Print", 2), ("if err != nil", 2), ("chan ", 1)],
    ),
    (
        "java",
        &[("import java", 2), ("public class ", 1), ("public static void main", 2), ("@Override", 2), ("package com.", 1)],
        &[("System.out.print", 2), ("String[] ", 1), ("private final ", 1), ("new ArrayList<", 2)],
    ),
    (
        "kotlin",
        &[("fun ", 2), ("data class ", 2), ("val ", 1), ("override fun ", 2), ("suspend fun ", 2)],
        &[("println(", 1), ("?: ", 1), ("listOf(", 1)],
    ),
    (
        "swift",
        &[("import SwiftUI", 2), ("import Foundation", 2), ("import UIKit", 2), ("guard let ", 2), ("if let ", 1), ("@State ", 2), ("func ", 1)],
        &[("some View", 2), (" -> String", 1), ("print(\"", 1)],
    ),
    (
        "cpp",
        &[("using namespace ", 2), ("template <", 2), ("template<", 2), ("#include <iostream>", 2), ("#include <vector>", 2), ("#include <string>", 2)],
        &[("std::", 1), ("cout <<", 2)],
    ),
    (
        "c",
        &[("#include <stdio.h>", 2), ("#include <stdlib.h>", 2), ("#include ", 1), ("int main(", 1), ("#define ", 1), ("typedef struct", 2)],
        &[("printf(\"", 1), ("malloc(", 1)],
    ),
    (
        "ruby",
        &[("require '", 1), ("puts ", 1), ("attr_accessor ", 2), ("attr_reader ", 2), ("elsif ", 1), ("module ", 1)],
        &[(" do |", 2), (".each do", 2), (".nil?", 1)],
    ),
    (
        "bash",
        &[("sudo ", 2), ("apt install ", 2), ("brew install ", 2), ("git ", 1), ("cd ", 1), ("npm ", 1), ("docker ", 1), ("curl ", 1), ("cargo ", 1), ("composer ", 1), ("export ", 1), ("echo ", 1), ("if [ ", 2), ("if [[ ", 2), ("chmod ", 1), ("mkdir ", 1), ("ssh ", 1), ("$ ", 1)],
        &[("; then", 2), (" && ", 1), (" | grep ", 2), ("$(", 1), ("\"$1\"", 1), (" --", 1)],
    ),
];

/// The canonical language name of `code` (as in [`crate::highlight::language_for`]), or `None`
/// when it isn't clear enough.
pub fn detect(code: &str) -> Option<&'static str> {
    let code = code.trim();
    let first = code.lines().next()?.trim();
    let lower = first.to_ascii_lowercase();

    // Opening lines that settle it.
    if let Some(interpreter) = lower.strip_prefix("#!") {
        return ["python", "node", "ruby", "perl", "php", "bash", "zsh", "sh"]
            .into_iter()
            .find(|name| interpreter.contains(name))
            .and_then(crate::highlight::language_for);
    }
    if lower.starts_with("<?php") || code.contains("<?php") || code.contains("<?=") {
        return Some("php");
    }
    if first.starts_with("diff --git ") || (first.starts_with("--- ") && code.contains("\n+++ ")) || is_hunk(first) {
        return Some("diff");
    }
    if is_markup(code, &lower) {
        return Some("html");
    }
    if is_json(code) {
        return Some("json");
    }
    if is_sql(code) {
        return Some("sql");
    }

    let lines: Vec<&str> = code.lines().take(MAX_LINES).map(str::trim).collect();
    let mut scores: Vec<(&'static str, u32)> = RULES
        .iter()
        .map(|(lang, starts, anywhere)| {
            let start: u32 = starts.iter().filter(|(m, _)| lines.iter().any(|l| l.starts_with(m))).map(|(_, w)| w).sum();
            let any: u32 = anywhere.iter().filter(|(m, _)| lines.iter().any(|l| l.contains(m))).map(|(_, w)| w).sum();
            (*lang, start + any)
        })
        .collect();
    let mut add = |lang: &str, score: u32| {
        if let Some(entry) = scores.iter_mut().find(|(l, _)| *l == lang) {
            entry.1 += score;
        }
    };
    if lines.iter().any(|l| is_php_assignment(l)) {
        add("php", 2);
    }
    // `def f(x):` and `class A:` are Python; Ruby has no colon and closes with `end`.
    let python_block = |l: &&str| (l.starts_with("def ") || l.starts_with("class ")) && l.ends_with(':');
    if lines.iter().any(python_block) {
        add("python", 2);
    } else if lines.iter().any(|l| l.starts_with("def ") || l.starts_with("class ")) && lines.contains(&"end") {
        add("ruby", 2);
    }
    if lines.iter().any(|l| is_python_import(l)) {
        add("python", 2);
    }
    // TypeScript is JavaScript with types: what counts for one counts for the other.
    let js = scores.iter().find(|(l, _)| *l == "javascript").map_or(0, |(_, s)| *s);
    if let Some(ts) = scores.iter_mut().find(|(l, s)| *l == "typescript" && *s >= ENOUGH) {
        ts.1 += js;
    }

    let best = scores.iter().map(|(_, s)| *s).max().unwrap_or(0);
    if best >= ENOUGH {
        let mut top = scores.iter().filter(|(_, s)| *s == best);
        let (lang, _) = top.next()?;
        // A tie is no answer.
        return top.next().is_none().then_some(*lang);
    }
    if is_css(&lines) {
        return Some("css");
    }
    None
}

fn is_hunk(line: &str) -> bool {
    line.starts_with("@@ -") && line[4..].contains(" @@")
}

/// Starts with a tag and has a closing one (`<T> …` in prose or generics doesn't).
fn is_markup(code: &str, first_lower: &str) -> bool {
    if first_lower.starts_with("<!doctype") || first_lower.starts_with("<?xml") {
        return true;
    }
    let tag = code.strip_prefix('<').is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_alphabetic() || c == '!'));
    tag && code.ends_with('>') && (code.contains("</") || code.contains("/>"))
}

fn is_json(code: &str) -> bool {
    let inner = match (code.chars().next(), code.chars().last()) {
        (Some('{'), Some('}')) | (Some('['), Some(']')) if code.len() > 2 => code[1..code.len() - 1].trim_start(),
        _ => return false,
    };
    // The first thing inside is a quoted key, or an object / array holding one.
    let inner = inner.trim_start_matches(|c: char| c == '{' || c == '[' || c.is_whitespace());
    let Some(rest) = inner.strip_prefix('"') else { return false };
    rest.find('"').is_some_and(|end| rest[end + 1..].trim_start().starts_with(':'))
}

fn is_sql(code: &str) -> bool {
    // Skip leading `--` comments.
    let body: Vec<&str> = code.lines().map(str::trim).skip_while(|l| l.is_empty() || l.starts_with("--")).collect();
    let words = body.join(" ").to_ascii_lowercase();
    let has = |w: &str| words.contains(w);
    // "Select a file from the list" is prose: ask for some SQL punctuation as well.
    let punctuated = words.contains(['*', ';', '=', '(']);
    (words.starts_with("select ") && has(" from ") && punctuated)
        || (words.starts_with("insert into ") && (has(" values") || has(" select ")))
        || (words.starts_with("update ") && has(" set ") && has("="))
        || (words.starts_with("delete from ") && punctuated)
        || ["create table ", "alter table ", "drop table ", "create index "].iter().any(|s| words.starts_with(s)) && punctuated
}

/// `$name = …;` / `$name[] = …;` (shell assigns without the `$`).
fn is_php_assignment(line: &str) -> bool {
    let Some(rest) = line.strip_prefix('$') else { return false };
    let name = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '_').len();
    let after = rest[name..].trim_start_matches("[]").trim_start();
    name > 0 && line.ends_with([';', '[', '(', '{']) && after.starts_with('=')
}

/// `import a.b as c` / `from x import y` without the quotes and semicolons of JS and Java.
fn is_python_import(line: &str) -> bool {
    if line.contains(['\'', '"', ';', '{']) {
        return false;
    }
    let words: Vec<&str> = line.split_whitespace().collect();
    match words.as_slice() {
        ["from", _, "import", _, ..] => true,
        ["import", _, "as", _] => true,
        _ => false,
    }
}

/// A selector line ending in `{` and a `property: value;` line.
fn is_css(lines: &[&str]) -> bool {
    let selector = |l: &&str| l.ends_with('{') && (l.starts_with(['.', '#', '@', ':', '*']) || l.starts_with(|c: char| c.is_ascii_lowercase())) && !l.contains(['(', '=']);
    let property = |l: &&str| {
        l.ends_with(';')
            && l.split_once(':').is_some_and(|(name, _)| !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c == '-'))
    };
    lines.iter().any(selector) && lines.iter().any(property) && lines.contains(&"}")
}

#[cfg(test)]
mod tests {
    use super::detect;

    #[test]
    fn recognises_common_languages() {
        for (lang, code) in [
            ("php", "<?php\necho 'hoi';\n?>"),
            ("php", "$user = User::find(1);\nreturn $user;"),
            ("php", "public function index()\n{\n    return $this->items;\n}"),
            ("rust", "fn main() {\n    println!(\"hi\");\n}"),
            ("rust", "let mut x = vec![1];"),
            ("python", "def f(x):\n    return x"),
            ("python", "import numpy as np\nx = np.zeros(3)"),
            ("javascript", "const x = 1;\nconsole.log(x);"),
            ("javascript", "const add = (a, b) => a + b;"),
            ("typescript", "const greet = (name: string) => {\n  console.log(name);\n};"),
            ("go", "func main() {\n\tfmt.Println(\"hi\")\n}"),
            ("java", "public class A {\n  public static void main(String[] args) {\n    System.out.println(1);\n  }\n}"),
            ("kotlin", "fun main() {\n    println(\"hi\")\n}"),
            ("swift", "import SwiftUI\nstruct A: View {\n  var body: some View { Text(\"x\") }\n}"),
            ("cpp", "#include <iostream>\nint main() { std::cout << 1; }"),
            ("c", "#include <stdio.h>\nint main(void) { printf(\"x\"); }"),
            ("ruby", "def hi\n  puts 'x'\nend"),
            ("bash", "#!/bin/sh\nls"),
            ("bash", "cd app && npm install"),
            ("python", "#!/usr/bin/env python3\nx = 1"),
            ("json", "{\n  \"a\": 1\n}"),
            ("json", "[{\"a\": 1}]"),
            ("sql", "SELECT * FROM users\nWHERE id = 1;"),
            ("html", "<div class=\"a\">\n  <b>x</b>\n</div>"),
            ("css", ".a {\n  color: red;\n}"),
            ("diff", "@@ -1,2 +1,2 @@\n-a\n+b"),
        ] {
            assert_eq!(detect(code), Some(lang), "{code}");
        }
    }

    #[test]
    fn unclear_text_gets_no_language() {
        for text in [
            "",
            "   \n ",
            "hello world",
            "let me know\nif this works",
            "Select a file from the list",
            "update the docs and set a date",
            "from Monday we import more\nthanks",
            "x = 1",
            "2026-12-24 09:47:51 INFO started",
            "[note] see below",
            "{ something }",
            "héé, wat is dit — €5?",
            "@@ -",
        ] {
            assert_eq!(detect(text), None, "{text}");
        }
    }

    #[test]
    fn names_are_canonical() {
        for (lang, ..) in super::RULES {
            assert_eq!(crate::highlight::language_for(lang), Some(*lang));
        }
    }
}
