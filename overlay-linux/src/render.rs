use crate::state::OverlayState;
use ab_glyph::{Font, FontRef, PxScale, ScaleFont};
use tiny_skia::{
    Color, FillRule, FilterQuality, Paint, PathBuilder, Pattern, PixmapMut, PixmapRef, Rect,
    SpreadMode, Stroke, Transform,
};

pub fn row_metrics(state: &OverlayState) -> (f32, f32, f32) {
    let av = state.config.avatar_size.clamp(18.0, 128.0);
    let fs = state.config.font_size.clamp(10.0, 28.0);
    let pod_r = av * 0.5 + 3.0;
    let bar_h = (fs + 12.0).max(av * 0.82).min(pod_r * 1.9);
    let row_h = (pod_r * 2.0 + 8.0).max(bar_h + 10.0);
    let card_w = (pod_r * 2.0 + fs * 11.5 + 78.0).max(240.0);
    (card_w, row_h, pod_r)
}

pub fn thumb_dimensions(state: &OverlayState) -> (f32, f32) {
    let (card_w, _, pod_r) = row_metrics(state);
    let left_offset = (pod_r + 3.0) + pod_r + 2.0;
    let right_edge = card_w - 10.0;
    let vw = (right_edge - left_offset).max(120.0);
    let vh = vw * (9.0 / 16.0);
    (vw, vh)
}

pub fn card_size(state: &OverlayState) -> (u32, u32) {
    let (card_w, row_h, pod_r) = row_metrics(state);
    let av = state.config.avatar_size.clamp(18.0, 56.0);
    let fs = state.config.font_size.clamp(10.0, 28.0);
    let bar_h = (fs + 12.0).max(av * 0.82).min(pod_r * 1.9);
    let bar_drop = (row_h - bar_h) * 0.5;
    let (_, thumb_h) = thumb_dimensions(state);
    let mut total_h = 8.0;
    let mut videos_shown = 0usize;
    for peer in &state.peers {
        total_h += row_h;
        if videos_shown < state.config.max_videos && state.video_frames.contains_key(&peer.peer_id)
        {
            total_h += (thumb_h - bar_drop + 6.0).max(0.0);
            videos_shown += 1;
        }
    }

    (card_w.ceil() as u32, total_h.ceil() as u32)
}

pub fn load_font_for_family(family: Option<&str>) -> Option<FontRef<'static>> {
    if let Some(fam) = family.filter(|s| !s.trim().is_empty()) {
        if let Ok(output) = std::process::Command::new("fc-match")
            .args(["-f", "%{file}", fam])
            .output()
        {
            if output.status.success() {
                let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if !path.is_empty() {
                    if let Ok(bytes) = std::fs::read(&path) {
                        let leaked: &'static [u8] = Box::leak(bytes.into_boxed_slice());
                        if let Some(font) = FontRef::try_from_slice(leaked).ok() {
                            return Some(font);
                        }
                    }
                }
            }
        }
    }
    load_system_font()
}

pub fn load_system_font() -> Option<FontRef<'static>> {
    let font_bytes = std::fs::read("/usr/share/fonts/TTF/DejaVuSans.ttf")
        .or_else(|_| std::fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"))
        .ok()
        .map(|v| Box::leak(v.into_boxed_slice()) as &'static [u8]);
    font_bytes.and_then(|b| FontRef::try_from_slice(b).ok())
}
pub fn render_argb8888(
    canvas: &mut [u8],
    canvas_width: u32,
    canvas_height: u32,
    offset_x: f32,
    offset_y: f32,
    scale: f32,
    state: &OverlayState,
    font: Option<&FontRef<'static>>,
) {
    canvas.fill(0);
    if state.peers.is_empty() || canvas_width == 0 || canvas_height == 0 {
        return;
    }

    let s = scale.max(1.0);
    let ox = offset_x * s;
    let oy = offset_y * s;
    let (card_w_dp, row_h_dp, pod_r_dp) = row_metrics(state);
    let box_w = card_w_dp * s;
    let av_dp = state.config.avatar_size.clamp(18.0, 128.0);
    let fs_dp = state.config.font_size.clamp(10.0, 28.0);
    let bar_h_dp = (fs_dp + 12.0).max(av_dp * 0.82).min(pod_r_dp * 1.9);

    let mut pixmap =
        PixmapMut::from_bytes(canvas, canvas_width, canvas_height).expect("valid pixmap buffer");

    let [br, bg, bb, ba] = state.theme.bg_rgba;
    let mut bg_paint = Paint::default();
    bg_paint.set_color(Color::from_rgba8(br, bg, bb, ba));

    let [tr, tg, tb, ta] = state.theme.talking_rgba;
    let mut talk_paint = Paint::default();
    talk_paint.set_color(Color::from_rgba8(tr, tg, tb, ta));
    let mut talk_stroke = Stroke::default();
    talk_stroke.width = 2.0 * s;

    let rounded = state.theme.rounded;
    let mut cursor_y = oy + 4.0 * s;
    let mut videos_drawn = 0usize;

    for peer in &state.peers {
        let pod_r = pod_r_dp * s;
        let bar_h = bar_h_dp * s;
        let cx = ox + (pod_r_dp + 3.0) * s;
        let cy = cursor_y + (row_h_dp * 0.5) * s;
        let bar_top = cy - bar_h * 0.5;
        let bar_bot = cy + bar_h * 0.5;
        let bar_right = ox + box_w - 4.0 * s;

        // Build silhouette
        let silhouette = if rounded {
            let pill_r = bar_h * 0.5;
            let mut union = PathBuilder::new();

            if let Some(pod) = PathBuilder::from_circle(cx, cy, pod_r) {
                union.push_path(&pod);
            }
            if let Some(pill_cap) = PathBuilder::from_circle(bar_right - pill_r, cy, pill_r) {
                union.push_path(&pill_cap);
            }
            if let Some(rect) = Rect::from_xywh(cx, bar_top, (bar_right - pill_r) - cx, bar_h) {
                union.push_rect(rect);
            }
            union.finish()
        } else {
            let mut union = PathBuilder::new();
            if let Some(pod_sq) = Rect::from_xywh(cx - pod_r, cy - pod_r, pod_r * 2.0, pod_r * 2.0)
            {
                union.push_rect(pod_sq);
            }
            if let Some(bar_rect) =
                Rect::from_xywh(cx + pod_r, bar_top, bar_right - (cx + pod_r), bar_h)
            {
                union.push_rect(bar_rect);
            }
            union.finish()
        };

        if let Some(ref shape) = silhouette {
            pixmap.fill_path(
                shape,
                &bg_paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        // Border
        if peer.talking {
            if rounded {
                let pill_r = bar_h * 0.5;
                let dx = (pod_r * pod_r - pill_r * pill_r).max(0.0).sqrt();
                let theta = (pill_r / pod_r).asin();
                let mut outline = PathBuilder::new();
                // Top horizontal edge -> right cap -> bottom horizontal edge -> left circular pod arc
                outline.move_to(cx + dx, bar_top);
                outline.line_to(bar_right - pill_r, bar_top);
                arc_to(
                    &mut outline,
                    bar_right - pill_r,
                    cy,
                    pill_r,
                    -std::f32::consts::FRAC_PI_2,
                    std::f32::consts::PI,
                    16,
                );
                outline.line_to(cx + dx, bar_bot);
                arc_to(
                    &mut outline,
                    cx,
                    cy,
                    pod_r,
                    theta,
                    std::f32::consts::TAU - 2.0 * theta,
                    28,
                );
                outline.close();
                if let Some(path) = outline.finish() {
                    pixmap.stroke_path(
                        &path,
                        &talk_paint,
                        &talk_stroke,
                        Transform::identity(),
                        None,
                    );
                }
            } else {
                let mut outline = PathBuilder::new();
                outline.move_to(cx - pod_r, cy - pod_r);
                outline.line_to(cx + pod_r, cy - pod_r);
                outline.line_to(cx + pod_r, bar_top);
                outline.line_to(bar_right, bar_top);
                outline.line_to(bar_right, bar_bot);
                outline.line_to(cx + pod_r, bar_bot);
                outline.line_to(cx + pod_r, cy + pod_r);
                outline.line_to(cx - pod_r, cy + pod_r);
                outline.close();
                if let Some(path) = outline.finish() {
                    pixmap.stroke_path(
                        &path,
                        &talk_paint,
                        &talk_stroke,
                        Transform::identity(),
                        None,
                    );
                }
            }
        }

        // Avatar clip shape
        let av_r = (av_dp * 0.5) * s;
        let av_clip = if rounded {
            PathBuilder::from_circle(cx, cy, av_r)
        } else {
            Rect::from_xywh(cx - av_r, cy - av_r, av_r * 2.0, av_r * 2.0).map(|r| {
                let mut pb = PathBuilder::new();
                pb.push_rect(r);
                pb.finish().unwrap()
            })
        };

        if let Some(clip_path) = av_clip {
            let cached = peer.avatar_key.as_ref().and_then(|k| state.avatars.get(k));

            if let Some(av) = cached {
                if let Some(av_pixmap) = PixmapRef::from_bytes(&av.rgba, av.width, av.height) {
                    let scale_x = (av_r * 2.0) / (av.width as f32);
                    let scale_y = (av_r * 2.0) / (av.height as f32);
                    let pat_transform = Transform::from_scale(scale_x, scale_y)
                        .post_translate(cx - av_r, cy - av_r);
                    let mut av_paint = Paint::default();
                    av_paint.shader = Pattern::new(
                        av_pixmap,
                        SpreadMode::Pad,
                        FilterQuality::Bilinear,
                        1.0,
                        pat_transform,
                    );
                    pixmap.fill_path(
                        &clip_path,
                        &av_paint,
                        FillRule::Winding,
                        Transform::identity(),
                        None,
                    );
                }
            } else {
                let mut av_paint = Paint::default();
                av_paint.set_color(Color::from_rgba8(90, 110, 220, 255));
                pixmap.fill_path(
                    &clip_path,
                    &av_paint,
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
            }
        }

        // Status icons
        let [txr, txg, txb, txa] = state.theme.text_rgba;
        let icon_color = Color::from_rgba8(txr, txg, txb, txa);
        let danger_color = Color::from_rgba8(235, 75, 75, 255);
        let mut icon_x = bar_right - 16.0 * s;

        if peer.watching_me {
            draw_watching_eye_icon(&mut pixmap, icon_x, cy, s, icon_color);
            icon_x -= 18.0 * s;
        }
        if peer.deafened {
            draw_deafened_speaker_icon(&mut pixmap, icon_x, cy, s, danger_color);
            icon_x -= 18.0 * s;
        }
        if peer.muted {
            draw_muted_mic_icon(&mut pixmap, icon_x, cy, s, danger_color);
        }

        if let Some(f) = font {
            draw_text(
                &mut pixmap,
                f,
                &peer.name,
                (cx + pod_r + 6.0 * s).round(),
                (cy + (fs_dp * 0.35) * s).round(),
                fs_dp * s,
                state.theme.text_rgba,
            );
        }

        cursor_y += row_h_dp * s;

        if videos_drawn < state.config.max_videos {
            if let Some(vf) = state.video_frames.get(&peer.peer_id) {
                videos_drawn += 1;
                let (max_w_dp, thumb_h_dp) = thumb_dimensions(state);
                let src_aspect = (vf.width as f32) / (vf.height.max(1) as f32);
                let vw_dp = (thumb_h_dp * src_aspect).min(max_w_dp).max(16.0);
                let vw = vw_dp * s;
                let vh = thumb_h_dp * s;
                let area_left = cx + pod_r + 2.0 * s;
                let vx = area_left + ((max_w_dp * s) - vw) * 0.5;
                let vy = bar_bot;

                if let Some(v_pixmap) = PixmapRef::from_bytes(&vf.rgba, vf.width, vf.height) {
                    let sx = vw / (vf.width as f32);
                    let sy = vh / (vf.height as f32);
                    let v_transform = Transform::from_scale(sx, sy).post_translate(vx, vy);
                    let mut v_paint = Paint::default();
                    v_paint.shader = Pattern::new(
                        v_pixmap,
                        SpreadMode::Pad,
                        FilterQuality::Bilinear,
                        1.0,
                        v_transform,
                    );

                    if let Some(v_rect) = Rect::from_xywh(vx, vy, vw, vh) {
                        if rounded {
                            if let Some(rpath) = rounded_rect_path(v_rect, 8.0 * s) {
                                pixmap.fill_path(
                                    &rpath,
                                    &v_paint,
                                    FillRule::Winding,
                                    Transform::identity(),
                                    None,
                                );
                                if peer.talking {
                                    pixmap.stroke_path(
                                        &rpath,
                                        &talk_paint,
                                        &talk_stroke,
                                        Transform::identity(),
                                        None,
                                    );
                                }
                            }
                        } else {
                            pixmap.fill_rect(v_rect, &v_paint, Transform::identity(), None);
                            if peer.talking {
                                let mut pb = PathBuilder::new();
                                pb.push_rect(v_rect);
                                if let Some(rpath) = pb.finish() {
                                    pixmap.stroke_path(
                                        &rpath,
                                        &talk_paint,
                                        &talk_stroke,
                                        Transform::identity(),
                                        None,
                                    );
                                }
                            }
                        }
                    }
                }
                cursor_y = vy + vh + 6.0 * s;
            }
        }
    }

    // Swap little-endian
    for px in canvas.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
}

fn arc_to(
    pb: &mut PathBuilder,
    cx: f32,
    cy: f32,
    r: f32,
    start_angle: f32,
    sweep: f32,
    steps: usize,
) {
    for i in 1..=steps {
        let t = (i as f32) / (steps as f32);
        let ang = start_angle + sweep * t;
        pb.line_to(cx + r * ang.cos(), cy + r * ang.sin());
    }
}

fn make_line_stroke(s: f32) -> Stroke {
    let mut st = Stroke::default();
    st.width = 1.5 * s;
    st.line_cap = tiny_skia::LineCap::Round;
    st.line_join = tiny_skia::LineJoin::Round;
    st
}

fn draw_muted_mic_icon(pixmap: &mut PixmapMut, cx: f32, cy: f32, s: f32, color: Color) {
    let mut paint = Paint::default();
    paint.set_color(color);
    let stroke = make_line_stroke(s);

    let mut pb = PathBuilder::new();
    if let Some(cap) = Rect::from_xywh(cx - 2.2 * s, cy - 6.0 * s, 4.4 * s, 7.0 * s) {
        pb.push_rect(cap);
    }

    pb.move_to(cx - 4.5 * s, cy - 2.0 * s);
    arc_to(
        &mut pb,
        cx,
        cy - 1.5 * s,
        4.5 * s,
        std::f32::consts::PI,
        -std::f32::consts::PI,
        12,
    );

    pb.move_to(cx, cy + 3.0 * s);
    pb.line_to(cx, cy + 6.0 * s);
    pb.move_to(cx - 3.0 * s, cy + 6.0 * s);
    pb.line_to(cx + 3.0 * s, cy + 6.0 * s);

    pb.move_to(cx - 5.5 * s, cy - 5.5 * s);
    pb.line_to(cx + 5.5 * s, cy + 5.5 * s);

    if let Some(path) = pb.finish() {
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn draw_deafened_speaker_icon(pixmap: &mut PixmapMut, cx: f32, cy: f32, s: f32, color: Color) {
    let mut paint = Paint::default();
    paint.set_color(color);
    let stroke = make_line_stroke(s);

    let mut pb = PathBuilder::new();

    pb.move_to(cx - 5.0 * s, cy - 2.2 * s);
    pb.line_to(cx - 2.5 * s, cy - 2.2 * s);
    pb.line_to(cx + 1.5 * s, cy - 5.5 * s);
    pb.line_to(cx + 1.5 * s, cy + 5.5 * s);
    pb.line_to(cx - 2.5 * s, cy + 2.2 * s);
    pb.line_to(cx - 5.0 * s, cy + 2.2 * s);
    pb.close();

    pb.move_to(cx - 5.5 * s, cy - 5.5 * s);
    pb.line_to(cx + 5.5 * s, cy + 5.5 * s);

    if let Some(path) = pb.finish() {
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn draw_watching_eye_icon(pixmap: &mut PixmapMut, cx: f32, cy: f32, s: f32, color: Color) {
    let mut paint = Paint::default();
    paint.set_color(color);
    let stroke = make_line_stroke(s);

    let mut pb = PathBuilder::new();

    pb.move_to(cx - 6.5 * s, cy);
    pb.quad_to(cx, cy - 4.8 * s, cx + 6.5 * s, cy);
    pb.quad_to(cx, cy + 4.8 * s, cx - 6.5 * s, cy);
    pb.close();
    if let Some(path) = pb.finish() {
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }

    if let Some(iris) = PathBuilder::from_circle(cx, cy, 2.0 * s) {
        pixmap.fill_path(
            &iris,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

fn draw_text(
    pixmap: &mut PixmapMut,
    font: &FontRef,
    text: &str,
    mut x: f32,
    y: f32,
    size: f32,
    text_rgba: [u8; 4],
) {
    let [tr, tg, tb, ta] = text_rgba;
    let alpha_scale = (ta as f32) / 255.0;
    let scale = PxScale::from(size);
    let scaled = font.as_scaled(scale);
    for ch in text.chars() {
        let glyph = scaled.scaled_glyph(ch);
        let advance = scaled.h_advance(glyph.id);
        if let Some(outlined) = font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            outlined.draw(|gx, gy, cov| {
                let px = (x + bounds.min.x + gx as f32) as i32;
                let py = (y + bounds.min.y + gy as f32) as i32;
                if px >= 0
                    && py >= 0
                    && (px as u32) < pixmap.width()
                    && (py as u32) < pixmap.height()
                {
                    let idx = ((py as u32 * pixmap.width() + px as u32) * 4) as usize;
                    let data = pixmap.data_mut();
                    let a = cov * alpha_scale;
                    if a > 0.0 {
                        let inv = 1.0 - a;
                        data[idx] = ((tr as f32) * a + (data[idx] as f32) * inv) as u8;
                        data[idx + 1] = ((tg as f32) * a + (data[idx + 1] as f32) * inv) as u8;
                        data[idx + 2] = ((tb as f32) * a + (data[idx + 2] as f32) * inv) as u8;
                        data[idx + 3] = ((255.0 * a) + (data[idx + 3] as f32) * inv) as u8;
                    }
                }
            });
        }
        x += advance;
    }
}

fn rounded_rect_path(rect: Rect, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min(rect.width() * 0.5).min(rect.height() * 0.5);
    let x0 = rect.left();
    let y0 = rect.top();
    let x1 = rect.right();
    let y1 = rect.bottom();
    let mut pb = PathBuilder::new();
    pb.move_to(x0 + r, y0);
    pb.line_to(x1 - r, y0);
    arc_to(
        &mut pb,
        x1 - r,
        y0 + r,
        r,
        -std::f32::consts::FRAC_PI_2,
        std::f32::consts::FRAC_PI_2,
        8,
    );
    pb.line_to(x1, y1 - r);
    arc_to(
        &mut pb,
        x1 - r,
        y1 - r,
        r,
        0.0,
        std::f32::consts::FRAC_PI_2,
        8,
    );
    pb.line_to(x0 + r, y1);
    arc_to(
        &mut pb,
        x0 + r,
        y1 - r,
        r,
        std::f32::consts::FRAC_PI_2,
        std::f32::consts::FRAC_PI_2,
        8,
    );
    pb.line_to(x0, y0 + r);
    arc_to(
        &mut pb,
        x0 + r,
        y0 + r,
        r,
        std::f32::consts::PI,
        std::f32::consts::FRAC_PI_2,
        8,
    );
    pb.close();
    pb.finish()
}
