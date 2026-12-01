//! Conservative inherited formatting for the subset of inline email CSS we retain.
//!
//! This deliberately does not implement selectors, layout CSS, positioning or external
//! stylesheets. Ammonia has already removed every property outside this small allow-list.

use cssparser::{
    match_ignore_ascii_case, AtRuleParser, CowRcStr, DeclarationParser, ParseError, Parser,
    ParserInput, QualifiedRuleParser, RuleBodyItemParser, RuleBodyParser, Token,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Edges {
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub left: i32,
}

impl Edges {
    fn from_css(values: &[i32]) -> Option<Self> {
        let (top, right, bottom, left) = match values {
            [all] => (*all, *all, *all, *all),
            [vertical, horizontal] => (*vertical, *horizontal, *vertical, *horizontal),
            [top, horizontal, bottom] => (*top, *horizontal, *bottom, *horizontal),
            [top, right, bottom, left] => (*top, *right, *bottom, *left),
            _ => return None,
        };
        Some(Self {
            top,
            right,
            bottom,
            left,
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct Computed {
    pub color: Option<String>,
    /// A non-inherited background colour for the current element.
    pub background: Option<String>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// Relative to the surrounding GTK widget's font size (14px is 1.0).
    pub size_mul: f32,
    pub align: Option<String>,
    pub mono: bool,
    /// A small system-font allow-list keeps Pango markup safe and predictable.
    pub font_family: Option<String>,
    /// CSS box-model spacing, bounded before it reaches GTK widget allocation.
    pub padding: Edges,
    pub margin: Edges,
}

impl Computed {
    pub fn child(&self, tag: &str, attrs: &[(String, String)]) -> Self {
        let inherited_size = if self.size_mul == 0.0 {
            1.0
        } else {
            self.size_mul
        };
        let mut next = self.clone();
        next.background = None;
        next.padding = Edges::default();
        next.margin = Edges::default();
        if next.size_mul == 0.0 {
            next.size_mul = 1.0;
        }

        match tag {
            "b" | "strong" => next.bold = true,
            "i" | "em" => next.italic = true,
            "u" => next.underline = true,
            "s" | "strike" | "del" => next.strike = true,
            "code" | "pre" | "tt" => next.mono = true,
            "small" => next.size_mul *= 0.85,
            "big" => next.size_mul *= 1.2,
            "h1" => {
                next.bold = true;
                next.size_mul *= 2.0;
            }
            "h2" => {
                next.bold = true;
                next.size_mul *= 1.5;
            }
            "h3" => {
                next.bold = true;
                next.size_mul *= 1.17;
            }
            "h4" => next.bold = true,
            "h5" => next.size_mul *= 0.83,
            "h6" => next.size_mul *= 0.67,
            "center" => next.align = Some("center".to_owned()),
            _ => {}
        }

        for (name, value) in attrs {
            match name.as_str() {
                "color" if tag == "font" => next.color = parse_color(value),
                "size" if tag == "font" => {
                    if let Ok(size) = value.parse::<f32>() {
                        next.size_mul *=
                            ((size.clamp(1.0, 7.0) - 3.0) * 0.18 + 1.0).clamp(0.65, 1.8);
                    }
                }
                "align" => {
                    let align = value.to_ascii_lowercase();
                    if matches!(align.as_str(), "left" | "center" | "right" | "justify") {
                        next.align = Some(align);
                    }
                }
                "bgcolor" if matches!(tag, "td" | "th" | "table" | "tr" | "p" | "div") => {
                    next.background = parse_color(value);
                }
                "style" => apply_inline_style(&mut next, value, inherited_size),
                _ => {}
            }
        }
        next
    }

    pub fn pango_size(&self) -> Option<&'static str> {
        let size = if self.size_mul == 0.0 {
            1.0
        } else {
            self.size_mul.clamp(0.5, 2.5)
        };
        Some(if size <= 0.6 {
            "xx-small"
        } else if size <= 0.78 {
            "x-small"
        } else if size <= 0.92 {
            "small"
        } else if size <= 1.1 {
            return None;
        } else if size <= 1.3 {
            "large"
        } else if size <= 1.6 {
            "x-large"
        } else {
            "xx-large"
        })
    }
}

struct InlineStyleParser<'a> {
    style: &'a mut Computed,
    /// CSS `em` and percentage font sizes resolve against the parent, not this element's
    /// tag defaults or a preceding declaration in the same style attribute.
    inherited_size: f32,
}

impl<'i> DeclarationParser<'i> for InlineStyleParser<'_> {
    type Declaration = ();
    type Error = ();

    fn parse_value<'t>(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i, 't>,
    ) -> Result<Self::Declaration, ParseError<'i, Self::Error>> {
        input.parse_entirely(|input| {
            match_ignore_ascii_case! { &name,
                "color" => {
                    self.style.color = parse_color_value(input)?;
                },
                "background-color" | "background" => {
                    // Deliberately support only a single solid colour. Gradients, URLs and
                    // other shorthand layers are ignored rather than interpreted.
                    self.style.background = parse_color_value(input)?;
                },
                "padding" => {
                    self.style.padding = parse_edges(input, false)?;
                },
                "margin" => {
                    self.style.margin = parse_edges(input, true)?;
                },
                "padding-top" => self.style.padding.top = parse_edge(input, false)?,
                "padding-right" => self.style.padding.right = parse_edge(input, false)?,
                "padding-bottom" => self.style.padding.bottom = parse_edge(input, false)?,
                "padding-left" => self.style.padding.left = parse_edge(input, false)?,
                "margin-top" => self.style.margin.top = parse_edge(input, true)?,
                "margin-right" => self.style.margin.right = parse_edge(input, true)?,
                "margin-bottom" => self.style.margin.bottom = parse_edge(input, true)?,
                "margin-left" => self.style.margin.left = parse_edge(input, true)?,
                "font-weight" => {
                    let token = input.next()?.clone();
                    match token {
                        Token::Ident(value) if value.eq_ignore_ascii_case("bold") => {
                            self.style.bold = true
                        }
                        Token::Ident(value) if value.eq_ignore_ascii_case("normal") => {
                            self.style.bold = false
                        }
                        Token::Number { value, .. } if value.is_finite() => {
                            self.style.bold = value >= 600.0
                        }
                        _ => return Err(input.new_unexpected_token_error(token)),
                    }
                },
                "font-family" => {
                    let token = input.next()?.clone();
                    let candidate = match token {
                        Token::Ident(value) => value.to_string(),
                        Token::QuotedString(value) => value.to_string(),
                        _ => return Err(input.new_unexpected_token_error(token)),
                    };
                    let family = [
                        ("georgia", "Georgia"),
                        ("times new roman", "Times New Roman"),
                        ("arial", "Arial"),
                        ("helvetica", "Helvetica"),
                        ("sans-serif", "Sans"),
                        ("serif", "Serif"),
                        ("monospace", "Monospace"),
                    ]
                    .iter()
                    .find(|(name, _)| candidate.eq_ignore_ascii_case(name))
                    .map(|(_, family)| (*family).to_owned());
                    self.style.font_family = family;
                    // Consume any fallbacks; only the first allow-listed family is used.
                    while !input.is_exhausted() {
                        let _ = input.next()?;
                    }
                },
                "font-style" => {
                    let token = input.next()?.clone();
                    match token {
                        Token::Ident(value)
                            if value.eq_ignore_ascii_case("italic")
                                || value.eq_ignore_ascii_case("oblique") =>
                        {
                            self.style.italic = true
                        }
                        Token::Ident(value) if value.eq_ignore_ascii_case("normal") => {
                            self.style.italic = false
                        }
                        _ => return Err(input.new_unexpected_token_error(token)),
                    }
                },
                "text-decoration" => {
                    let mut underline = false;
                    let mut strike = false;
                    let mut saw_value = false;
                    while !input.is_exhausted() {
                        let token = input.next()?.clone();
                        match token {
                            Token::Ident(value) if value.eq_ignore_ascii_case("none") => {
                                saw_value = true;
                                underline = false;
                                strike = false;
                            }
                            Token::Ident(value) if value.eq_ignore_ascii_case("underline") => {
                                saw_value = true;
                                underline = true;
                            }
                            Token::Ident(value) if value.eq_ignore_ascii_case("line-through") => {
                                saw_value = true;
                                strike = true;
                            }
                            _ => return Err(input.new_unexpected_token_error(token)),
                        }
                    }
                    if !saw_value {
                        return Err(input.new_custom_error(()));
                    }
                    self.style.underline = underline;
                    self.style.strike = strike;
                },
                "font-size" => {
                    let token = input.next()?.clone();
                    let multiplier = match token {
                        Token::Dimension { value, ref unit, .. } if value.is_finite() => {
                            if unit.eq_ignore_ascii_case("px") {
                                Some(value / 14.0)
                            } else if unit.eq_ignore_ascii_case("pt") {
                                Some(value * 1.333_333_4 / 14.0)
                            } else if unit.eq_ignore_ascii_case("em") {
                                Some(self.inherited_size * value)
                            } else {
                                None
                            }
                        }
                        Token::Percentage { unit_value, .. } if unit_value.is_finite() => {
                            Some(self.inherited_size * unit_value)
                        },
                        Token::Ident(ref value) if value.eq_ignore_ascii_case("xx-small") => Some(0.6),
                        Token::Ident(ref value) if value.eq_ignore_ascii_case("x-small") => Some(0.72),
                        Token::Ident(ref value) if value.eq_ignore_ascii_case("small") => Some(0.85),
                        Token::Ident(ref value) if value.eq_ignore_ascii_case("medium") => Some(1.0),
                        Token::Ident(ref value) if value.eq_ignore_ascii_case("large") => Some(1.2),
                        Token::Ident(ref value) if value.eq_ignore_ascii_case("x-large") => Some(1.45),
                        Token::Ident(ref value) if value.eq_ignore_ascii_case("xx-large") => Some(1.8),
                        _ => None,
                    };
                    self.style.size_mul = multiplier
                        .filter(|value| value.is_finite() && *value > 0.0)
                        .ok_or_else(|| input.new_unexpected_token_error(token))?
                        .clamp(0.5, 2.5);
                },
                "text-align" => {
                    let token = input.next()?.clone();
                    let Token::Ident(value) = token else {
                        return Err(input.new_unexpected_token_error(token));
                    };
                    let value = value.to_ascii_lowercase();
                    if !matches!(value.as_str(), "left" | "center" | "right" | "justify") {
                        return Err(input.new_custom_error(()));
                    }
                    self.style.align = Some(value);
                },
                _ => return Err(input.new_custom_error(())),
            }
            Ok(())
        })
    }
}

impl<'i> AtRuleParser<'i> for InlineStyleParser<'_> {
    type Prelude = ();
    type AtRule = ();
    type Error = ();
}

impl<'i> QualifiedRuleParser<'i> for InlineStyleParser<'_> {
    type Prelude = ();
    type QualifiedRule = ();
    type Error = ();
}

impl<'i> RuleBodyItemParser<'i, (), ()> for InlineStyleParser<'_> {
    fn parse_declarations(&self) -> bool {
        true
    }

    fn parse_qualified(&self) -> bool {
        false
    }
}

fn parse_edge<'i, 't>(
    input: &mut Parser<'i, 't>,
    allow_negative: bool,
) -> Result<i32, ParseError<'i, ()>> {
    let token = input.next()?.clone();
    let value = match token {
        Token::Number { value: 0.0, .. } => 0.0,
        Token::Dimension {
            value, ref unit, ..
        } if value.is_finite() => {
            if unit.eq_ignore_ascii_case("px") {
                value
            } else if unit.eq_ignore_ascii_case("pt") {
                value * 1.333_333_4
            } else {
                return Err(input.new_unexpected_token_error(token));
            }
        }
        _ => return Err(input.new_unexpected_token_error(token)),
    };
    let lower = if allow_negative { -32.0 } else { 0.0 };
    Ok(value.round().clamp(lower, 64.0) as i32)
}

fn parse_edges<'i, 't>(
    input: &mut Parser<'i, 't>,
    allow_negative: bool,
) -> Result<Edges, ParseError<'i, ()>> {
    let mut values = Vec::with_capacity(4);
    while !input.is_exhausted() && values.len() < 5 {
        values.push(parse_edge(input, allow_negative)?);
    }
    Edges::from_css(&values).ok_or_else(|| input.new_custom_error(()))
}

fn apply_inline_style(style: &mut Computed, raw: &str, inherited_size: f32) {
    // Keep parsing bounded even if a hostile message contains an unusually long style attr.
    if raw.len() > 16_384 {
        return;
    }
    let mut input = ParserInput::new(raw);
    let mut parser = Parser::new(&mut input);
    let mut declarations = InlineStyleParser {
        style,
        inherited_size,
    };
    for declaration in RuleBodyParser::new(&mut parser, &mut declarations) {
        // Invalid declarations are ignored individually. This keeps a malformed property
        // from suppressing valid declarations which follow it.
        let _ = declaration;
    }
}

fn parse_color_value<'i, 't>(
    input: &mut Parser<'i, 't>,
) -> Result<Option<String>, ParseError<'i, ()>> {
    let token = input.next()?.clone();
    let value = match token {
        Token::Hash(value) | Token::IDHash(value) => {
            let (red, green, blue, alpha) = cssparser::color::parse_hash_color(value.as_bytes())
                .map_err(|_| input.new_custom_error(()))?;
            if alpha < 0.999_999 {
                return Err(input.new_custom_error(()));
            }
            Some(format!("#{red:02x}{green:02x}{blue:02x}"))
        }
        Token::Ident(value) if value.eq_ignore_ascii_case("transparent") => {
            return Err(input.new_custom_error(()));
        }
        Token::Ident(value) => {
            let (red, green, blue) = cssparser::color::parse_named_color(&value)
                .map_err(|_| input.new_custom_error(()))?;
            Some(format!("#{red:02x}{green:02x}{blue:02x}"))
        }
        Token::Function(name)
            if name.eq_ignore_ascii_case("rgb") || name.eq_ignore_ascii_case("rgba") =>
        {
            input.parse_nested_block(parse_rgb_function)?
        }
        _ => return Err(input.new_unexpected_token_error(token)),
    };
    Ok(value)
}

fn parse_rgb_function<'i, 't>(
    input: &mut Parser<'i, 't>,
) -> Result<Option<String>, ParseError<'i, ()>> {
    // Keep whether a channel was written as a percentage. The fourth component is
    // opacity (0..1 or 0..100%), not another 0..255 colour channel.
    let mut components = Vec::with_capacity(4);
    while !input.is_exhausted() {
        let token = input.next()?.clone();
        match token {
            Token::Number { value, .. } if value.is_finite() => {
                components.push((value, false));
            }
            Token::Percentage { unit_value, .. } if unit_value.is_finite() => {
                components.push((unit_value, true));
            }
            Token::Comma | Token::Delim('/') => {}
            _ => return Err(input.new_unexpected_token_error(token)),
        }
    }
    if components.len() != 3 && components.len() != 4 {
        return Err(input.new_custom_error(()));
    }

    let channel = |(value, percent): (f32, bool)| {
        if percent {
            (value * 255.0).clamp(0.0, 255.0)
        } else {
            value.clamp(0.0, 255.0)
        }
    };
    let alpha = components
        .get(3)
        .map(|(value, _)| value.clamp(0.0, 1.0))
        .unwrap_or(1.0);

    // Pango markup in this renderer stores opaque #RRGGBB values. Do not silently turn a
    // translucent email colour into an opaque one; leave it inherited / on the paper base.
    if alpha < 0.999_999 {
        return Err(input.new_custom_error(()));
    }

    let red = channel(components[0]).round() as u8;
    let green = channel(components[1]).round() as u8;
    let blue = channel(components[2]).round() as u8;
    Ok(Some(format!("#{red:02x}{green:02x}{blue:02x}")))
}

/// Parses one CSS colour and returns a canonical, Pango-safe `#rrggbb` value.
/// Transparent colours return `None` so they reveal the native paper background.
pub fn parse_color(raw: &str) -> Option<String> {
    if raw.len() > 128 {
        return None;
    }
    let mut input = ParserInput::new(raw);
    let mut parser = Parser::new(&mut input);
    parser.parse_entirely(parse_color_value).ok().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(style: &mut Computed, raw: &str) {
        let inherited_size = if style.size_mul == 0.0 {
            1.0
        } else {
            style.size_mul
        };
        apply_inline_style(style, raw, inherited_size);
    }

    #[test]
    fn inherits_and_overrides_safe_properties() {
        let root = Computed::default();
        let bold = root.child("strong", &[]);
        assert!(bold.bold);
        let normal = bold.child("span", &[("style".into(), "font-weight:normal".into())]);
        assert!(!normal.bold);
    }

    #[test]
    fn parses_css_colour_names_hex_and_rgb_functions() {
        assert_eq!(parse_color("#abc").as_deref(), Some("#aabbcc"));
        assert_eq!(parse_color("#112233").as_deref(), Some("#112233"));
        assert!(parse_color("#11223380").is_none());
        assert_eq!(parse_color("red").as_deref(), Some("#ff0000"));
        assert_eq!(parse_color("rgb(255, 0, 128)").as_deref(), Some("#ff0080"));
        assert_eq!(
            parse_color("rgba(100%, 0%, 0%, 1)").as_deref(),
            Some("#ff0000")
        );
        assert!(parse_color("rgba(100%, 0%, 0%, 0.5)").is_none());
        assert!(parse_color("rgba(100%, 0%, 0%, 0%)").is_none());
        assert!(parse_color("transparent").is_none());
        assert!(parse_color("url(javascript:alert(1))").is_none());
    }

    #[test]
    fn declaration_parser_handles_functions_and_ignores_bad_values() {
        let mut style = Computed::default();
        apply(
            &mut style,
            "color: rgb(20, 40, 60); font-weight: 700; text-decoration: underline line-through; position:fixed; font-style:italic",
        );
        assert_eq!(style.color.as_deref(), Some("#14283c"));
        assert!(style.bold);
        assert!(style.underline);
        assert!(style.strike);
        assert!(style.italic);
    }

    #[test]
    fn em_font_sizes_resolve_against_the_parent_size() {
        let root = Computed::default();
        let heading = root.child("h1", &[]);
        assert!((heading.size_mul - 2.0).abs() < 0.001);

        let span = heading.child("span", &[("style".into(), "font-size:1em".into())]);
        assert!((span.size_mul - 2.0).abs() < 0.001);

        let normalised = heading.child(
            "span",
            &[("style".into(), "font-size:1em;font-size:50%".into())],
        );
        assert!((normalised.size_mul - 1.0).abs() < 0.001);
    }

    #[test]
    fn style_inheritance_resets_box_model_and_background_but_keeps_text_styles() {
        let parent = Computed {
            background: Some("#ffffff".to_owned()),
            color: Some("#222222".to_owned()),
            padding: Edges {
                top: 8,
                right: 8,
                bottom: 8,
                left: 8,
            },
            margin: Edges {
                top: 2,
                right: 2,
                bottom: 2,
                left: 2,
            },
            ..Computed::default()
        };
        let child = parent.child("span", &[]);
        assert_eq!(child.color.as_deref(), Some("#222222"));
        assert!(child.background.is_none());
        assert_eq!(child.padding, Edges::default());
        assert_eq!(child.margin, Edges::default());
    }
    #[test]
    fn parses_solid_background_shorthand_and_box_spacing() {
        let mut style = Computed::default();
        apply(
            &mut style,
            "background: #172536; padding: 30px 38px 18px; margin: 4px 8px; font-family: Georgia, serif",
        );
        assert_eq!(style.background.as_deref(), Some("#172536"));
        assert_eq!(
            style.padding,
            Edges {
                top: 30,
                right: 38,
                bottom: 18,
                left: 38,
            }
        );
        assert_eq!(
            style.margin,
            Edges {
                top: 4,
                right: 8,
                bottom: 4,
                left: 8,
            }
        );
        assert_eq!(style.font_family.as_deref(), Some("Georgia"));
    }

    #[test]
    fn rejects_background_images_and_bounds_spacing() {
        let mut style = Computed::default();
        apply(
            &mut style,
            "background: url(https://example.org/a.png); padding: 999px",
        );
        assert!(style.background.is_none());
        assert_eq!(
            style.padding,
            Edges {
                top: 64,
                right: 64,
                bottom: 64,
                left: 64,
            }
        );
    }
}
