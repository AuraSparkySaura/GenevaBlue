use super::stick;

#[test]
fn radial_response_preserves_direction() {
    for dead in [0.0, 0.15, 0.5] {
        for dx in -16i32..=16 {
            for dy in -16i32..=16 {
                let (x, y) = stick(dx, dy, 200.0, dead);
                let pixels = ((dx * dx + dy * dy) as f64).sqrt();
                if pixels == 0.0 {
                    assert_eq!((x, y), (0.0, 0.0));
                    continue;
                }
                let radius = f64::from(dead) + (1.0 - f64::from(dead)) * (pixels / 12.0).min(1.0);
                assert!((f64::from(x) - f64::from(dx) * radius / pixels).abs() < 0.000001);
                assert!((f64::from(y) - f64::from(dy) * radius / pixels).abs() < 0.000001);
            }
        }
    }
}
