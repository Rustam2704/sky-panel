//! Unit checks of the Qt arithmetic pieces of `render::vector` (the pixel-exact proofs are in vector_oracle.rs and the
//! per-module differential tests vector_gray / vector_stroker / vector_cosmetic / vector_rasterizer).
#![allow(clippy::expect_used, clippy::unwrap_used)]

use sky_panel::render::vector::color::{byte_mul, premultiply_with_extra_alpha, q_round, Color};
use sky_panel::render::vector::gradient::{color_table32, LinearGradient};
use sky_panel::render::vector::path::{FillRule, PainterPath};
use sky_panel::render::vector::svg::SvgDocument;
use sky_panel::render::vector::transform::{RectF, Transform, Tx};

#[test]
fn q_round_rounds_half_away_from_zero() {
    assert_eq!([q_round(0.5), q_round(-0.5), q_round(1.4999), q_round(-1.5), q_round(2.5)], [1, -1, 1, -2, 3]);
}

#[test]
fn byte_mul_is_the_qt_rounding() {
    // (c*a + ((c*a)>>8) + 0x80) >> 8 per channel; 255 keeps the value, 0 clears it
    assert_eq!(byte_mul(0x80_ff_01_00, 255), 0x80_ff_01_00);
    assert_eq!(byte_mul(0xff_ff_ff_ff, 0), 0);
    assert_eq!(byte_mul(0x00_00_00_ff, 128), 0x80);
}

#[test]
fn span_colour_is_premultiplied_through_16_bits() {
    // qPremultiplyWithExtraAlpha(QColor(0x48, 0xda, 0xf9, 255), 158): alpha16 = (65535 * 158) >> 8
    let c = premultiply_with_extra_alpha(Color::rgb(0x48, 0xda, 0xf9), 158);
    assert_eq!(c.a, ((65535u32 * 158) >> 8) as u16);
    assert_eq!(premultiply_with_extra_alpha(Color::rgb(1, 2, 3), 0), Color::TRANSPARENT);
}

#[test]
fn transform_types_follow_qtransform() {
    let mut t = Transform::new();
    assert_eq!(t.tx_type(), Tx::None);
    t.translate(3.0, 4.0);
    assert_eq!(t.tx_type(), Tx::Translate);
    t.scale(2.0, 2.0);
    assert_eq!(t.tx_type(), Tx::Scale);
    // translate then scale: the translation stays in the outer coordinates (QTransform::scale)
    assert_eq!(t.map(1.0, 1.0), (5.0, 6.0));
    let (inv, ok) = t.inverted();
    assert!(ok);
    assert_eq!(inv.map(5.0, 6.0), (1.0, 1.0));
    let r = t.map_rect(RectF::new(0.0, 0.0, 10.0, 20.0));
    assert_eq!((r.x, r.y, r.w, r.h), (3.0, 4.0, 20.0, 40.0));
    t.rotate(90.0);
    assert_eq!(t.tx_type(), Tx::Rotate);
}

#[test]
fn painter_path_keeps_qts_element_rules() {
    let mut p = PainterPath::new();
    assert!(p.is_empty());
    p.move_to(1.0, 1.0);
    p.move_to(2.0, 2.0); // replaces the trailing moveTo
    p.line_to(2.0, 2.0); // a line to the current point is dropped
    assert!(p.is_empty());
    p.line_to(5.0, 2.0);
    p.close_subpath();
    assert_eq!(p.elements.len(), 3);
    p.set_fill_rule(FillRule::Winding);
    assert!(p.winding_fill);
}

#[test]
fn gradient_table_has_the_stop_colours_at_both_ends() {
    let mut g = LinearGradient::new(0.0, 0.0, 0.0, 1.0);
    g.set_color_at(0.0, Color::rgb(255, 0, 0));
    g.set_color_at(1.0, Color::rgb(0, 0, 255));
    let t = color_table32(&g, 256);
    assert_eq!(t.len(), 1024);
    assert_eq!(t[0], 0xffff_0000);
    assert_eq!(t[1023], 0xff00_00ff);
}

#[test]
fn svg_numbers_and_sizes_follow_qguisvg() {
    // width "85.200" is stored as int(85.2) = 85 (QSvgDocument::setWidth(int)); the viewBox keeps 85.2
    let d = SvgDocument::parse(br#"<svg xmlns="http://www.w3.org/2000/svg" width="85.200" height="44" viewBox="0 0 85.200 44"><path d="M0 0h10v10z"/></svg>"#).expect("parse");
    assert_eq!(d.size(), (85, 44));
    let (img, unsupported) = d.render_scaled(86, 44);
    assert!(unsupported.is_empty());
    // the triangle (0,0) (10,0) (10,10) covers pixel (9, 1) fully, and not (1, 9)
    assert_eq!(img.data[86 + 9], 0xff00_0000);
    assert_eq!(img.data[9 * 86 + 1], 0);
    assert!(SvgDocument::parse(b"<svg><g></svg>").is_err());
}
