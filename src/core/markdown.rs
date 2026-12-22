//! Parser Markdown mínimo para el Viewer (sin HTML).
//!
//! Soporta encabezados, párrafos, bloques de código, listas, citas, tablas y
//! reglas. La conversión Rmd→MD deja los chunks como bloques `r` y convierte
//! inline `` `r expr` `` en código con la expresión (no ejecuta nada).

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Heading { level: u8, text: String },
    Paragraph(String),
    Code { lang: String, lines: Vec<String> },
    List { ordered: bool, items: Vec<String> },
    Quote(String),
    Table { header: Vec<String>, rows: Vec<Vec<String>> },
    Rule,
    /// Imagen: nunca se dibuja gráfico de terminal, sólo una caja con alt/ruta.
    Image { alt: String, path: String },
}

pub fn parse(text: &str) -> Vec<Block> {
    let lines: Vec<&str> = text.lines().collect();
    let mut blocks = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        if trimmed.is_empty() {
            i += 1;
            continue;
        }
        // Código ```lang
        if let Some(rest) = trimmed.strip_prefix("```") {
            let lang = rest.trim().to_string();
            let mut code = Vec::new();
            i += 1;
            while i < lines.len() && !lines[i].trim_start().starts_with("```") {
                code.push(lines[i].to_string());
                i += 1;
            }
            i += 1; // cierre
            blocks.push(Block::Code { lang, lines: code });
            continue;
        }
        // Imagen sola en la línea: ![alt](ruta)
        if let Some((alt, path)) = image_line(trimmed) {
            blocks.push(Block::Image { alt, path });
            i += 1;
            continue;
        }
        // Encabezado
        if let Some(hashes) = heading(trimmed) {
            blocks.push(Block::Heading {
                level: hashes.0,
                text: hashes.1,
            });
            i += 1;
            continue;
        }
        // Regla
        if is_rule(trimmed) {
            blocks.push(Block::Rule);
            i += 1;
            continue;
        }
        // Tabla: línea con | seguida de separador
        if trimmed.contains('|') && i + 1 < lines.len() && is_table_sep(lines[i + 1].trim()) {
            let header = table_row(trimmed);
            i += 2;
            let mut rows = Vec::new();
            while i < lines.len() && lines[i].contains('|') && !lines[i].trim().is_empty() {
                rows.push(table_row(lines[i].trim()));
                i += 1;
            }
            blocks.push(Block::Table { header, rows });
            continue;
        }
        // Cita
        if let Some(q) = trimmed.strip_prefix('>') {
            let mut quote = q.trim().to_string();
            i += 1;
            while i < lines.len() {
                let Some(q) = lines[i].trim().strip_prefix('>') else {
                    break;
                };
                if !quote.is_empty() {
                    quote.push(' ');
                }
                quote.push_str(q.trim());
                i += 1;
            }
            blocks.push(Block::Quote(quote));
            continue;
        }
        // Lista
        if let Some((ordered, _)) = list_item(trimmed) {
            let mut items = Vec::new();
            while i < lines.len() {
                match list_item(lines[i].trim()) {
                    Some((o, item)) if o == ordered => items.push(item.to_string()),
                    Some(_) => break,
                    None => {
                        // continuación indentada
                        if lines[i].starts_with("  ") && !lines[i].trim().is_empty() {
                            if let Some(last) = items.last_mut() {
                                last.push(' ');
                                last.push_str(lines[i].trim());
                            }
                            i += 1;
                            continue;
                        }
                        break;
                    }
                }
                i += 1;
            }
            blocks.push(Block::List { ordered, items });
            continue;
        }
        // Párrafo
        let mut para = trimmed.to_string();
        i += 1;
        while i < lines.len() {
            let t = lines[i].trim();
            if t.is_empty()
                || t.starts_with('#')
                || t.starts_with("```")
                || t.starts_with('>')
                || is_rule(t)
                || list_item(t).is_some()
            {
                break;
            }
            para.push(' ');
            para.push_str(t);
            i += 1;
        }
        blocks.push(Block::Paragraph(para));
    }
    blocks
}

/// `![alt](ruta)` (con título opcional entre comillas) en una línea propia.
fn image_line(line: &str) -> Option<(String, String)> {
    let rest = line.strip_prefix("![")?;
    let close = rest.find("](")?;
    let alt = rest[..close].to_string();
    let after = &rest[close + 2..];
    let end = after.rfind(')')?;
    let mut target = after[..end].trim();
    // Quita un título: ruta "titulo"
    if let Some(idx) = target.find(char::is_whitespace) {
        target = &target[..idx];
    }
    Some((alt, target.to_string()))
}

fn heading(line: &str) -> Option<(u8, String)> {
    let level = line.chars().take_while(|c| *c == '#').count();
    if level == 0 || level > 6 {
        return None;
    }
    let rest = &line[level..];
    if !rest.starts_with(' ') {
        return None;
    }
    Some((level as u8, rest.trim().to_string()))
}

fn is_rule(line: &str) -> bool {
    let compact: String = line.chars().filter(|c| !c.is_whitespace()).collect();
    compact.len() >= 3
        && (compact.chars().all(|c| c == '-')
            || compact.chars().all(|c| c == '*')
            || compact.chars().all(|c| c == '_'))
}

fn is_table_sep(line: &str) -> bool {
    line.contains('-')
        && line
            .chars()
            .all(|c| matches!(c, '|' | '-' | ':' | ' '))
        && line.contains('|')
}

fn table_row(line: &str) -> Vec<String> {
    line.trim_matches('|')
        .split('|')
        .map(|c| c.trim().to_string())
        .collect()
}

fn list_item(line: &str) -> Option<(bool, &str)> {
    if let Some(rest) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* "))
        .or_else(|| line.strip_prefix("+ "))
    {
        return Some((false, rest));
    }
    let dot = line.find(". ")?;
    if dot > 0 && line[..dot].chars().all(|c| c.is_ascii_digit()) {
        return Some((true, &line[dot + 2..]));
    }
    None
}

/// Convierte un Rmd a Markdown: chunks `{r}` a bloques `r` e inline
/// `` `r expr` `` a código con `expr`. No ejecuta código.
pub fn rmd_to_md(text: &str) -> String {
    let mut out = String::new();
    let mut in_chunk = false;
    for line in text.lines() {
        let t = line.trim_start();
        if !in_chunk && t.starts_with("```{") {
            in_chunk = true;
            out.push_str("```r\n");
            continue;
        }
        if in_chunk && t.starts_with("```") {
            in_chunk = false;
            out.push_str("```\n");
            continue;
        }
        if in_chunk {
            out.push_str(line);
            out.push('\n');
        } else {
            out.push_str(&inline_r(line));
            out.push('\n');
        }
    }
    out
}

fn inline_r(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(i) = rest.find("`r ") {
        let (before, after) = rest.split_at(i);
        out.push_str(before);
        match after[3..].find('`') {
            Some(end) => {
                out.push('`');
                out.push_str(after[3..3 + end].trim());
                out.push('`');
                rest = &after[3 + end + 1..];
            }
            None => {
                out.push_str(after);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mixed_blocks() {
        let md = "# Título\n\nUn párrafo\nque sigue.\n\n- uno\n- dos\n\n```r\n1+1\n```\n\n---\n";
        let blocks = parse(md);
        assert_eq!(
            blocks,
            vec![
                Block::Heading {
                    level: 1,
                    text: "Título".into()
                },
                Block::Paragraph("Un párrafo que sigue.".into()),
                Block::List {
                    ordered: false,
                    items: vec!["uno".into(), "dos".into()]
                },
                Block::Code {
                    lang: "r".into(),
                    lines: vec!["1+1".into()]
                },
                Block::Rule,
            ]
        );
    }

    #[test]
    fn parses_table_and_quote() {
        let blocks = parse("> ojo\n\n| a | b |\n|---|---|\n| 1 | 2 |\n");
        assert_eq!(
            blocks,
            vec![
                Block::Quote("ojo".into()),
                Block::Table {
                    header: vec!["a".into(), "b".into()],
                    rows: vec![vec!["1".into(), "2".into()]]
                },
            ]
        );
    }

    #[test]
    fn image_line_becomes_placeholder() {
        let blocks = parse("![plot de ventas](plots/ventas.png)\n");
        assert_eq!(
            blocks,
            vec![Block::Image {
                alt: "plot de ventas".into(),
                path: "plots/ventas.png".into()
            }]
        );
        let con_titulo = parse("![x](a.png \"t\")\n");
        assert_eq!(
            con_titulo,
            vec![Block::Image {
                alt: "x".into(),
                path: "a.png".into()
            }]
        );
    }

    #[test]
    fn ordered_list() {
        let blocks = parse("1. a\n2. b\n");
        assert_eq!(
            blocks,
            vec![Block::List {
                ordered: true,
                items: vec!["a".into(), "b".into()]
            }]
        );
    }

    #[test]
    fn rmd_conversion_marks_chunks_and_inline() {
        let rmd = "El valor es `r 1 + 1`.\n\n```{r}\nx <- 1\n```\n";
        let md = rmd_to_md(rmd);
        assert!(md.contains("El valor es `1 + 1`."));
        assert!(md.contains("```r\nx <- 1\n```"));
    }
}
