// SPDX-License-Identifier: GPL-3.0-or-later
//! Comparison of two recorded flights (identity proof, Task 9).

/// A point of a flight: simulated time (s) and position (cm).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub t: f64,
    pub pos_cm: [f32; 3],
}

/// Reads a bench recording (`step,sim_time_s,a0..a7,x,y,z,qx..qw`).
pub fn parse_csv(text: &str) -> Result<Vec<Sample>, String> {
    text.lines()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .enumerate()
        .map(|(n, line)| {
            let c: Vec<&str> = line.split(',').collect();
            let f = |i: usize| c.get(i).and_then(|v| v.trim().parse::<f64>().ok());
            match (f(1), f(10), f(11), f(12)) {
                (Some(t), Some(x), Some(y), Some(z)) => Ok(Sample {
                    t,
                    pos_cm: [x as f32, y as f32, z as f32],
                }),
                _ => Err(format!("line {} unreadable", n + 2)),
            }
        })
        .collect()
}

/// Position of `b` at time `t` (linear interpolation), if `t` is within flight `b`.
fn at(b: &[Sample], t: f64) -> Option<[f64; 3]> {
    let i = b.partition_point(|s| s.t < t);
    let hi = b.get(i)?;
    if hi.t == t || i == 0 {
        return (hi.t == t).then(|| hi.pos_cm.map(f64::from));
    }
    let lo = &b[i - 1];
    let k = (t - lo.t) / (hi.t - lo.t);
    Some(std::array::from_fn(|j| {
        f64::from(lo.pos_cm[j]) + k * f64::from(hi.pos_cm[j] - lo.pos_cm[j])
    }))
}

/// Tolerated start gap between two recordings (s).
const MAX_START_GAP_S: f64 = 0.5;

/// Maximum position gap (m) between `a` and `b` at the times of `a`, up to `horizon_s`. Rejects
/// flights that do not both cover `[common start, horizon]`, those that start more than 0.5 s
/// apart, and unreadable positions: an empty
/// or truncated flight must never pass for a zero gap.
pub fn max_gap(a: &[Sample], b: &[Sample], horizon_s: f64) -> Result<f64, String> {
    let last = |v: &[Sample]| v.last().map_or(f64::NEG_INFINITY, |s| s.t);
    if last(a) < horizon_s {
        return Err(format!(
            "flight a too short: {:.2} s < {horizon_s} s",
            last(a)
        ));
    }
    if last(b) < horizon_s {
        return Err(format!(
            "flight b too short: {:.2} s < {horizon_s} s",
            last(b)
        ));
    }
    // the recordings start a few frames apart: compare from the common start,
    // provided neither starts clearly after the other
    let first = |v: &[Sample]| v.first().map_or(f64::INFINITY, |s| s.t);
    let start = first(a).max(first(b));
    if (first(a) - first(b)).abs() > MAX_START_GAP_S {
        return Err(format!(
            "starts too far apart: {:.3} s and {:.3} s",
            first(a),
            first(b)
        ));
    }
    let mut gap = 0f64;
    for s in a
        .iter()
        .skip_while(|s| s.t < start)
        .take_while(|s| s.t <= horizon_s)
    {
        let p = at(b, s.t).ok_or_else(|| format!("flight b missing at t = {:.3} s", s.t))?;
        let d2: f64 = (0..3)
            .map(|j| (f64::from(s.pos_cm[j]) - p[j]).powi(2))
            .sum();
        let d = d2.sqrt() / 100.;
        if !d.is_finite() {
            return Err(format!("unreadable position at t = {:.3} s", s.t));
        }
        gap = gap.max(d);
    }
    Ok(gap)
}

/// `ucb-bench compare a.csv b.csv`: prints the maximum gap over 20 s.
pub fn run(a: &str, b: &str) -> Result<(), String> {
    let read = |p: &str| {
        std::fs::read_to_string(p)
            .map_err(|e| format!("{p}: {e}"))
            .and_then(|t| parse_csv(&t))
    };
    let (va, vb) = (read(a)?, read(b)?);
    println!("maximum gap over 20 s: {:.4} m", max_gap(&va, &vb, 20.)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flight(dx_cm: f32) -> Vec<Sample> {
        (0..2000)
            .map(|i| {
                let t = i as f64 * 0.007;
                Sample {
                    t,
                    pos_cm: [
                        100. * t.sin() as f32 + dx_cm,
                        30. * t as f32,
                        5. * (t * t) as f32,
                    ],
                }
            })
            .collect()
    }

    #[test]
    fn zero_gap_if_identical() {
        let a = flight(0.);
        assert_eq!(max_gap(&a, &a, 10.), Ok(0.));
    }

    #[test]
    fn linear_gap() {
        let (a, b) = (flight(0.), flight(100.));
        assert!((max_gap(&a, &b, 10.).unwrap() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn horizon_and_different_rates() {
        // b sampled at another rate: interpolation gives a near-zero gap
        let a = flight(0.);
        let b: Vec<Sample> = a.iter().step_by(3).copied().collect();
        assert!(max_gap(&a, &b, 5.).unwrap() < 0.01);
        // beyond the horizon, the gap does not count
        let mut c = a.clone();
        for s in c.iter_mut().filter(|s| s.t > 10.) {
            s.pos_cm[0] += 1000.;
        }
        assert_eq!(max_gap(&a, &c, 10.), Ok(0.));
    }

    #[test]
    fn empty_or_truncated_flight_rejected() {
        let a = flight(0.);
        assert!(max_gap(&a, &[], 10.).is_err(), "b empty");
        let short: Vec<Sample> = a.iter().take_while(|s| s.t < 5.).copied().collect();
        assert!(
            max_gap(&a, &short, 10.).is_err(),
            "b truncated before the horizon"
        );
        assert!(
            max_gap(&short, &a, 10.).is_err(),
            "a truncated before the horizon"
        );
        let mut late = a.clone();
        late.retain(|s| s.t > 1.);
        assert!(max_gap(&a, &late, 10.).is_err(), "b starts after a");
        let mut nan = a.clone();
        nan[100].pos_cm[0] = f32::NAN;
        assert!(max_gap(&a, &nan, 10.).is_err(), "unreadable position");
    }

    #[test]
    fn csv_read() {
        let txt = "step,sim_time_s,a0,a1,a2,a3,a4,a5,a6,a7,x,y,z,qx,qy,qz,qw\n1,0.5,0,0,0,0,0,0,0,0,10,20,30,0,0,0,1\n";
        assert_eq!(
            parse_csv(txt).unwrap(),
            vec![Sample {
                t: 0.5,
                pos_cm: [10., 20., 30.]
            }]
        );
    }
}
