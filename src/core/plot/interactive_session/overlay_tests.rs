use super::*;

const TARGET: ImageTarget = ImageTarget {
    size_px: (640, 360),
    scale_factor: 1.0,
    time_seconds: 0.0,
};

fn session() -> InteractivePlotSession {
    let plot: Plot = Plot::new()
        .scatter(&[0.0, 0.4, 0.5, 1.0], &[0.0, 0.5, 0.5, 1.0])
        .xlim(0.0, 1.0)
        .ylim(0.0, 1.0)
        .into();
    plot.prepare_interactive()
}

fn assert_patch(previous: &StampedInteractiveLayers, next: &StampedInteractiveLayers) {
    let (source, [x, y, width, height]) = next.overlay_update().expect("expected a partial update");
    assert!(Arc::ptr_eq(
        &source,
        previous.overlay.as_ref().unwrap().image()
    ));
    assert!(width * height < (source.width * source.height) as usize);
    let expected = next.overlay.as_ref().unwrap().pixels();
    let mut patched = source.pixels.clone();
    for row in y..y + height {
        let start = (row * source.width as usize + x) * 4;
        patched[start..start + width * 4].copy_from_slice(&expected[start..start + width * 4]);
    }
    assert!(patched == expected, "patch missed pixels");
}

#[test]
fn annotation_pixels_survive_hover_move_and_clear() {
    let session = session();
    let id = session.add_annotation(Annotation::vline(0.4)).unwrap();
    let plain = session.render_layers_stamped(TARGET).unwrap();
    let annotation = plain.overlay.as_ref().unwrap();
    let saved = annotation.pixels().to_vec();
    let mut previous = plain.clone();
    for x in [0.4, 0.5] {
        let position_px = session
            .data_to_screen(ViewportPoint::new(x, 0.5))
            .unwrap()
            .unwrap();
        session.apply_input(PlotInputEvent::Hover { position_px });
        let frame = session.render_layers_stamped(TARGET).unwrap();
        assert_patch(&previous, &frame);
        assert!(frame.overlay.as_ref().unwrap().pixels() != saved);
        previous = frame;
    }
    session.apply_input(PlotInputEvent::ClearHover);
    let cleared = session.render_layers_stamped(TARGET).unwrap();
    assert_patch(&previous, &cleared);
    assert!(cleared.overlay.as_ref().unwrap().same_buffer_as(annotation));
    assert!(annotation.pixels() == saved);
    session
        .update_annotation(id, Annotation::hline(0.6))
        .unwrap();
    let changed = session.render_layers_stamped(TARGET).unwrap();
    assert!(changed.overlay_update().is_none());
    assert!(changed.overlay.unwrap().pixels() != saved);
    session.remove_annotation(id).unwrap();
    let empty = session.render_to_image(TARGET).unwrap();
    assert!(empty.layers.overlay.is_none());
    assert!(Arc::ptr_eq(&empty.image, &empty.layers.base));
}

#[test]
fn unshared_overlay_reuses_pixels_and_restores_covered_annotations() {
    for annotated in [false, true] {
        let session = session();
        if annotated {
            session.add_annotation(Annotation::hline(0.5)).unwrap();
        }
        session.apply_input(PlotInputEvent::BrushStart {
            position_px: ViewportPoint::new(-5.0, 100.0),
        });
        session.apply_input(PlotInputEvent::BrushMove {
            position_px: ViewportPoint::new(400.0, 260.0),
        });
        let first = session.render_layers_stamped(TARGET).unwrap();
        let allocation = first.overlay.as_ref().unwrap().pixels().as_ptr();
        drop(first);
        session.apply_input(PlotInputEvent::BrushMove {
            position_px: ViewportPoint::new(100.0, 160.0),
        });
        let smaller = session.render_layers_stamped(TARGET).unwrap();
        assert_eq!(
            allocation,
            smaller.overlay.as_ref().unwrap().pixels().as_ptr()
        );
        session.invalidate();
        let clean = session.render_layers_stamped(TARGET).unwrap();
        assert!(smaller.overlay.unwrap().pixels() == clean.overlay.as_ref().unwrap().pixels());
        session.apply_input(PlotInputEvent::BrushEnd {
            position_px: ViewportPoint::new(210.0, 180.0),
        });
        let end = session.render_layers_stamped(TARGET).unwrap();
        assert_patch(&clean, &end);
        assert!(session.cancel_interaction());
        let cleared = session.render_layers_stamped(TARGET).unwrap();
        if annotated {
            assert_patch(&end, &cleared);
        } else {
            assert!(cleared.overlay.is_none());
            assert!(cleared.overlay_update().is_none());
        }
    }
}

#[test]
fn tooltip_patch_includes_clipped_text_and_selection() {
    let session = session();
    session.render_layers_stamped(TARGET).unwrap();
    let position_px = session
        .data_to_screen(ViewportPoint::new(0.0, 0.0))
        .unwrap()
        .unwrap();
    session.apply_input(PlotInputEvent::SelectAt { position_px });
    let selected = session.render_layers_stamped(TARGET).unwrap();
    let mut previous = selected.clone();
    for position_px in [
        ViewportPoint::new(0.0, 0.0),
        ViewportPoint::new(80.0, -10.0),
    ] {
        session.apply_input(PlotInputEvent::ShowTooltip {
            position_px,
            content: "clipped".to_owned(),
        });
        let next = session.render_layers_stamped(TARGET).unwrap();
        assert_patch(&previous, &next);
        previous = next;
    }
    session.apply_input(PlotInputEvent::HideTooltip);
    let cleared = session.render_layers_stamped(TARGET).unwrap();
    assert_patch(&previous, &cleared);
    assert!(cleared.overlay.unwrap().pixels() == selected.overlay.unwrap().pixels());
}

#[test]
fn overlay_composition_matches_full_blend_on_changes_and_cache_hits() {
    let session = session();
    for position_px in [
        ViewportPoint::new(630.0, 350.0),
        ViewportPoint::new(100.0, 120.0),
    ] {
        session.apply_input(PlotInputEvent::ShowTooltip {
            content: "local".to_owned(),
            position_px,
        });
        for dirty in [true, false] {
            let frame = session.render_to_image(TARGET).unwrap();
            assert_eq!(frame.layer_state.overlay_dirty, dirty);
            let full = compose_images(&frame.layers.base, frame.layers.overlay.as_ref().unwrap());
            assert!(frame.image.pixels == full.pixels);
        }
    }
}

#[test]
fn heatmap_hover_patch_covers_clipped_cells() {
    let values = vec![vec![1.0, 2.0, 3.0]];
    let plot: Plot = Plot::new()
        .heatmap_with(
            &values,
            crate::plots::heatmap::HeatmapConfig::new()
                .extent(0.0, 3.0, 0.0, 1.0)
                .colorbar(false),
        )
        .xlim(0.25, 2.75)
        .ylim(0.0, 1.0)
        .into();
    let session = plot.prepare_interactive();
    session.render_layers_stamped(TARGET).unwrap();
    let hover = |x| {
        let position_px = session
            .data_to_screen(ViewportPoint::new(x, 0.5))
            .unwrap()
            .unwrap();
        assert!(matches!(
            session.hit_test(position_px),
            HitResult::HeatmapCell { .. }
        ));
        session.apply_input(PlotInputEvent::Hover { position_px });
        session.render_layers_stamped(TARGET).unwrap()
    };
    let first = hover(0.5);
    let second = hover(2.5);
    assert_patch(&first, &second);
    session.invalidate();
    let fresh = session.render_layers_stamped(TARGET).unwrap();
    assert!(fresh.overlay.unwrap().pixels() == second.overlay.unwrap().pixels());
}
