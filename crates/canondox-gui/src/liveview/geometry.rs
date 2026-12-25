//! Geometría del visor, separada del widget para poder probarla.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Escala que hace caber `content` en `area`.
pub fn fit_scale(area: (f64, f64), content: (f64, f64)) -> f64 {
    if content.0 <= 0.0 || content.1 <= 0.0 {
        return 1.0;
    }
    (area.0 / content.0).min(area.1 / content.1).max(0.001)
}

/// Limita el desplazamiento para que la imagen nunca deje un hueco evitable.
pub fn clamp_pan(pan: (f64, f64), area: (f64, f64), size: (f64, f64)) -> (f64, f64) {
    let limit = |p: f64, a: f64, s: f64| {
        let m = ((s - a) / 2.0).max(0.0);
        p.clamp(-m, m)
    };
    (limit(pan.0, area.0, size.0), limit(pan.1, area.1, size.1))
}

/// Nuevo desplazamiento al cambiar de escala dejando quieto el punto `at` (relativo al centro).
pub fn zoom_pan(pan: (f64, f64), at: (f64, f64), ratio: f64) -> (f64, f64) {
    (at.0 - (at.0 - pan.0) * ratio, at.1 - (at.1 - pan.1) * ratio)
}

pub fn centered(area: (f64, f64), pan: (f64, f64), size: (f64, f64)) -> Rect {
    Rect {
        x: (area.0 - size.0) / 2.0 + pan.0,
        y: (area.1 - size.1) / 2.0 + pan.1,
        w: size.0,
        h: size.1,
    }
}

/// Mayor rectángulo centrado con proporción `ratio` (ancho/alto) dentro de `outer`.
pub fn crop_to_ratio(outer: Rect, ratio: f64) -> Rect {
    if ratio <= 0.0 || outer.h <= 0.0 {
        return outer;
    }
    let (w, h) = if outer.w / outer.h > ratio {
        (outer.h * ratio, outer.h)
    } else {
        (outer.w, outer.w / ratio)
    };
    Rect {
        x: outer.x + (outer.w - w) / 2.0,
        y: outer.y + (outer.h - h) / 2.0,
        w,
        h,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_the_limiting_side() {
        assert_eq!(fit_scale((200.0, 100.0), (100.0, 100.0)), 1.0);
        assert_eq!(fit_scale((50.0, 100.0), (100.0, 100.0)), 0.5);
        assert_eq!(fit_scale((50.0, 100.0), (0.0, 0.0)), 1.0);
    }

    #[test]
    fn pan_stays_inside() {
        assert_eq!(
            clamp_pan((500.0, 9.0), (100.0, 100.0), (300.0, 80.0)),
            (100.0, 0.0)
        );
    }

    #[test]
    fn zoom_keeps_point_under_cursor() {
        let (pan, at, ratio) = ((10.0, -5.0), (40.0, 20.0), 2.0);
        let new = zoom_pan(pan, at, ratio);
        // El punto de la imagen bajo el cursor, en coordenadas de la imagen, no cambia.
        assert_eq!(at.0 - pan.0, (at.0 - new.0) / ratio);
        assert_eq!(at.1 - pan.1, (at.1 - new.1) / ratio);
    }

    #[test]
    fn crops_both_ways() {
        let outer = Rect {
            x: 10.0,
            y: 0.0,
            w: 300.0,
            h: 200.0,
        };
        let square = crop_to_ratio(outer, 1.0);
        assert_eq!((square.x, square.w, square.h), (60.0, 200.0, 200.0));
        let wide = crop_to_ratio(outer, 3.0);
        assert_eq!((wide.y, wide.w, wide.h), (50.0, 300.0, 100.0));
    }
}
