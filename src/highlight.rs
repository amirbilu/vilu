//! Syntax colors for the text of a file.

use std::{path::Path, sync::LazyLock};

use ratatui::{
    buffer::Buffer,
    style::{Color, Style},
};
use syntect::{easy::HighlightLines, highlighting::Theme, parsing::SyntaxSet};
use two_face::theme::EmbeddedThemeName;

/// A line as pieces of text, each in one color.
pub type Colored = Vec<(Color, String)>;

// The syntaxes that `bat` ships: the usual set and more, TypeScript and TOML among them.
static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);
// Only this one theme is read out of the set, and it is always there.
static THEME: LazyLock<Theme> = LazyLock::new(|| {
    two_face::theme::extra()
        .get(EmbeddedThemeName::Base16EightiesDark)
        .clone()
});

/// Color the lines of the file at `path`, taken together as one text. `None`
/// for a kind of file whose syntax is not known.
pub fn highlight(path: &str, lines: &[&str]) -> Option<Vec<Colored>> {
    let path = Path::new(path);
    let extension = path.extension().and_then(|extension| extension.to_str());
    // JSX is read as the JavaScript it mostly is.
    let extension = extension.map(|extension| match extension {
        "jsx" => "js",
        other => other,
    });
    let name = path.file_name().and_then(|name| name.to_str());
    // Some files are known by their whole name, such as a Makefile, and
    // scripts with no extension by their first line, such as `#!/bin/sh`.
    let syntax = extension
        .and_then(|extension| SYNTAXES.find_syntax_by_extension(extension))
        .or_else(|| SYNTAXES.find_syntax_by_extension(name?))
        .or_else(|| SYNTAXES.find_syntax_by_first_line(lines.first()?))?;
    let mut highlighter = HighlightLines::new(syntax, &THEME);
    let mut colored = Vec::with_capacity(lines.len());
    for line in lines {
        let line = format!("{line}\n");
        let pieces = highlighter.highlight_line(&line, &SYNTAXES).ok()?;
        let line = pieces.into_iter().map(|(style, text)| {
            let color = style.foreground;
            let text = text.trim_end_matches('\n').to_string();
            (Color::Rgb(color.r, color.g, color.b), text)
        });
        colored.push(line.filter(|(_, text)| !text.is_empty()).collect());
    }
    Some(colored)
}

/// Paint a line from `x` up to `end`, leaving out its first `skip`
/// characters: in its colors, or plain without them.
pub fn paint(
    buf: &mut Buffer,
    (mut x, y): (u16, u16),
    end: u16,
    mut skip: usize,
    text: &str,
    colors: Option<&Colored>,
) {
    let plain = [(Color::Reset, text.to_string())];
    for (color, piece) in colors.map_or(&plain[..], Vec::as_slice) {
        let rest: String = piece.chars().skip(skip).collect();
        skip = skip.saturating_sub(piece.chars().count());
        let room = end.saturating_sub(x) as usize;
        (x, _) = buf.set_stringn(x, y, rest, room, Style::new().fg(*color));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_kinds_of_file_are_colored_piece_by_piece() {
        let lines = highlight("src/main.rs", &["fn main() {", "    // done", "}"]).unwrap();
        assert_eq!(lines.len(), 3);
        let text: String = lines[0].iter().map(|(_, text)| text.as_str()).collect();
        assert_eq!(text, "fn main() {");
        // A keyword and a comment are not the color of plain names.
        let color = |line: &Colored, piece: &str| {
            let found = line.iter().find(|(_, text)| text.trim() == piece);
            found.map(|(color, _)| *color)
        };
        assert_ne!(color(&lines[0], "fn"), color(&lines[0], "main"));
        assert_ne!(color(&lines[1], "// done"), color(&lines[0], "main"));
        assert!(highlight("App.jsx", &["const a = 1;"]).is_some());
        assert!(highlight("Cargo.toml", &["[package]"]).is_some());
        assert!(highlight("bin/run", &["#!/bin/sh", "echo hi"]).is_some());
        assert_eq!(highlight("notes.unknown-kind", &["text"]), None);
    }
}
