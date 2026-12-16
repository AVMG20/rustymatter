//! Code fence language tags.

/// (canonical name, aliases). Canonical names follow highlight.js / tree-sitter grammar names.
const LANGUAGES: &[(&str, &[&str])] = &[
    ("actionscript", &["as", "as3"]),
    ("applescript", &["osascript"]),
    (
        "bash",
        &["sh", "shell", "zsh", "shellscript", "console", "terminal"],
    ),
    ("c", &["h"]),
    ("clojure", &["clj", "cljs", "edn"]),
    ("cmake", &["cmake.in"]),
    ("coffeescript", &["coffee", "cson", "iced"]),
    ("cpp", &["c++", "cc", "cxx", "hpp", "hh", "h++", "hxx"]),
    ("csharp", &["cs", "c#", "dotnet"]),
    ("css", &[]),
    ("d", &[]),
    ("dart", &[]),
    ("diff", &["patch", "udiff"]),
    ("dockerfile", &["docker", "containerfile"]),
    ("elixir", &["ex", "exs"]),
    ("elm", &[]),
    ("erlang", &["erl"]),
    ("fortran", &["f90", "f95"]),
    ("fsharp", &["fs", "f#"]),
    ("gherkin", &["feature", "cucumber"]),
    ("go", &["golang"]),
    ("graphql", &["gql"]),
    ("groovy", &["gradle"]),
    ("handlebars", &["hbs", "mustache"]),
    ("haskell", &["hs"]),
    ("hcl", &["terraform", "tf"]),
    // No XML or Vue grammar ships: both highlight well enough as HTML.
    (
        "html",
        &["htm", "xhtml", "vue", "xml", "rss", "atom", "xsd", "xsl", "xslt", "plist", "svg"],
    ),
    ("http", &["https"]),
    ("ini", &["conf", "cfg", "properties", "editorconfig"]),
    ("java", &["jsp"]),
    ("javascript", &["js", "jsx", "mjs", "cjs", "node"]),
    ("json", &["json5", "jsonc", "jsonl"]),
    ("julia", &["jl"]),
    ("kotlin", &["kt", "kts"]),
    ("latex", &["tex"]),
    ("less", &[]),
    ("lisp", &["elisp", "emacs-lisp", "cl"]),
    ("lua", &[]),
    ("makefile", &["make", "mk", "mak"]),
    ("markdown", &["md", "mkd", "mkdown"]),
    ("matlab", &["octave"]),
    ("nginx", &["nginxconf"]),
    ("nix", &[]),
    ("objectivec", &["objc", "obj-c", "objective-c", "mm"]),
    ("ocaml", &["ml"]),
    ("perl", &["pl", "pm"]),
    ("php", &["php3", "php4", "php5", "php7", "php8", "phtml"]),
    ("plaintext", &["text", "txt", "plain", "none"]),
    ("powershell", &["ps", "ps1", "pwsh"]),
    ("protobuf", &["proto"]),
    ("puppet", &["pp"]),
    ("python", &["py", "py3", "python3", "gyp", "ipython"]),
    ("r", &[]),
    ("ruby", &["rb", "gemspec", "podspec", "thor", "irb", "rake"]),
    ("rust", &["rs"]),
    ("scala", &["sc"]),
    ("scheme", &["scm", "racket", "rkt"]),
    ("scss", &["sass"]),
    ("smalltalk", &["st"]),
    (
        "sql",
        &[
            "mysql",
            "pgsql",
            "postgres",
            "postgresql",
            "plsql",
            "sqlite",
        ],
    ),
    ("stylus", &["styl"]),
    ("swift", &[]),
    ("toml", &[]),
    ("tsx", &[]),
    ("twig", &["jinja", "jinja2", "django"]),
    ("typescript", &["ts", "mts", "cts"]),
    ("vbnet", &["vb", "visualbasic"]),
    ("vbscript", &["vbs"]),
    ("verilog", &["v", "sv", "systemverilog"]),
    ("vhdl", &[]),
    ("vim", &["viml", "vimscript"]),
    ("yaml", &["yml"]),
    ("zig", &[]),
];

/// Normalises a code fence tag to a canonical language name: `js` → `javascript`, `sh` → `bash`,
/// `yml` → `yaml`. Case-insensitive; anything after the first word is ignored (`rust,ignore`).
/// `None` for an empty or unknown tag.
pub fn language_for(tag: &str) -> Option<&'static str> {
    let word = tag
        .trim()
        .split(|c: char| c.is_whitespace() || c == ',' || c == '{')
        .next()?;
    let word = word.trim_start_matches('.').to_ascii_lowercase();
    if word.is_empty() {
        return None;
    }
    LANGUAGES
        .iter()
        .find(|(name, aliases)| *name == word || aliases.contains(&word.as_str()))
        .map(|(name, _)| *name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases() {
        assert_eq!(language_for("js"), Some("javascript"));
        assert_eq!(language_for("JS"), Some("javascript"));
        assert_eq!(language_for("sh"), Some("bash"));
        assert_eq!(language_for("yml"), Some("yaml"));
        assert_eq!(language_for("rust"), Some("rust"));
        assert_eq!(language_for("rs"), Some("rust"));
        assert_eq!(language_for("c++"), Some("cpp"));
        assert_eq!(language_for("ts"), Some("typescript"));
        assert_eq!(language_for("py"), Some("python"));
        assert_eq!(language_for(" rust,ignore "), Some("rust"));
        assert_eq!(language_for("python title=\"x\""), Some("python"));
        assert_eq!(language_for(".php"), Some("php"));
        assert_eq!(language_for(""), None);
        assert_eq!(language_for("klingon"), None);
        for (tag, lang) in [
            ("jsx", "javascript"), ("mjs", "javascript"), ("cjs", "javascript"), ("tsx", "tsx"),
            ("zsh", "bash"), ("shell", "bash"), ("console", "bash"), ("rb", "ruby"), ("md", "markdown"),
            ("hpp", "cpp"), ("kt", "kotlin"), ("golang", "go"), ("vue", "html"), ("xml", "html"),
            ("patch", "diff"), ("json", "json"),
        ] {
            assert_eq!(language_for(tag), Some(lang), "{tag}");
        }
    }

    #[test]
    fn table_has_no_duplicates() {
        let mut seen = std::collections::HashSet::new();
        for (name, aliases) in LANGUAGES {
            assert!(seen.insert(*name), "{name}");
            for alias in *aliases {
                assert!(seen.insert(*alias), "{alias}");
            }
        }
    }
}
