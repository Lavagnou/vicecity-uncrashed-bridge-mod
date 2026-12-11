// SPDX-License-Identifier: GPL-3.0-or-later
//! The rates asked by the client, applied to the drone with Uncrashed's own
//! `BP_MyController_C::Set Betaflight Rates(DroneRatesSettings)` (RE notes § 14).

use ucb_proto::FlightRates;

use crate::ue::call::Call;
use crate::ue::{UObjectPtr, Ue, mem};

/// `DroneRatesSettings` as Uncrashed lays it out (0x34 bytes).
#[must_use]
pub fn settings_bytes(r: &FlightRates) -> [u8; 0x34] {
    let mut b = [0u8; 0x34];
    let mut put = |at: usize, v: f32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    for (i, [rc_rate, rate, expo]) in r.axes.iter().copied().enumerate() {
        put(4 * i, rate);
        put(0xc + 4 * i, rc_rate);
        put(0x18 + 4 * i, expo);
    }
    put(0x24, r.throttle_mid);
    put(0x28, r.throttle_expo);
    put(0x2c, r.throttle_hover);
    b[0x30] = r.kind;
    b
}

/// Values asked by the client (rates, flight settings), and the drone they were last applied to.
#[derive(Debug)]
pub struct Wanted<T = FlightRates> {
    rates: Option<T>,
    applied_to: Option<UObjectPtr>,
}

impl<T> Default for Wanted<T> {
    fn default() -> Self {
        Self {
            rates: None,
            applied_to: None,
        }
    }
}

impl<T: Copy> Wanted<T> {
    pub fn set(&mut self, r: T) {
        self.rates = Some(r);
        self.applied_to = None;
    }

    /// The values to apply to `drone` now, if any.
    #[must_use]
    pub fn due(&self, drone: Option<UObjectPtr>) -> Option<T> {
        let d = drone?;
        (self.applied_to != Some(d)).then_some(self.rates?)
    }

    /// The values last asked for, applied or not.
    #[must_use]
    pub fn value(&self) -> Option<T> {
        self.rates
    }

    pub fn applied(&mut self, drone: UObjectPtr) {
        self.applied_to = Some(drone);
    }

    /// The drone changed build (official preset): apply them again.
    pub fn reapply(&mut self) {
        self.applied_to = None;
    }
}

/// The player controller of `pawn` (`BP_MyController_C`).
pub fn controller_of(ue: &Ue, pawn: UObjectPtr) -> Option<UObjectPtr> {
    ue.class_of(pawn)
        .and_then(|k| ue.property_offset(k, "Controller"))
        .and_then(|o| mem::ptr(pawn.0 + o))
        .map(UObjectPtr)
}

/// Applies `r` to `pawn` through its controller. `false` if Uncrashed lacks something.
pub fn apply(ue: &Ue, pawn: UObjectPtr, r: &FlightRates) -> bool {
    let Some(c) = controller_of(ue, pawn) else {
        return false;
    };
    let Some(k) = ue.class_of(c) else {
        return false;
    };
    let Some(mut call) = Call::new(ue, k, "Set Betaflight Rates") else {
        return false;
    };
    call.set("S_Rates", settings_bytes(r));
    // SAFETY: game thread (bridge tick); parameter laid out as Uncrashed's `DroneRatesSettings`.
    unsafe { call.invoke(c) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ue::UObjectPtr;
    use ucb_proto::FlightRates;

    fn rates() -> FlightRates {
        FlightRates {
            kind: 1,
            axes: [
                [190.0, 630.0, 0.31],
                [191.0, 631.0, 0.32],
                [192.0, 632.0, 0.33],
            ],
            throttle_mid: 0.45,
            throttle_expo: 0.2,
            throttle_hover: 0.55,
        }
    }

    fn f(b: &[u8], at: usize) -> f32 {
        f32::from_le_bytes(b[at..at + 4].try_into().unwrap())
    }

    /// `DroneRatesSettings`: SRate x3, RcRate x3, Expo x3, ThrMid, ThrExpo, ThrHover, RatesType.
    #[test]
    fn uncrashed_layout() {
        let b = settings_bytes(&rates());
        assert_eq!(b.len(), 0x34);
        assert_eq!(
            [f(&b, 0x0), f(&b, 0x4), f(&b, 0x8)],
            [630.0, 631.0, 632.0],
            "SRate = rate"
        );
        assert_eq!(
            [f(&b, 0xc), f(&b, 0x10), f(&b, 0x14)],
            [190.0, 191.0, 192.0],
            "RcRate"
        );
        assert_eq!(
            [f(&b, 0x18), f(&b, 0x1c), f(&b, 0x20)],
            [0.31, 0.32, 0.33],
            "Expo"
        );
        assert_eq!([f(&b, 0x24), f(&b, 0x28), f(&b, 0x2c)], [0.45, 0.2, 0.55]);
        assert_eq!(b[0x30], 1, "RatesType");
    }

    #[test]
    fn applied_once_per_drone() {
        let mut s = Wanted::default();
        let a = UObjectPtr(0x1000);
        assert_eq!(s.due(Some(a)), None, "nothing asked");
        s.set(rates());
        assert_eq!(s.due(None), None, "no drone yet");
        assert_eq!(s.due(Some(a)), Some(rates()));
        s.applied(a);
        assert_eq!(s.due(Some(a)), None, "already applied to this drone");
        // Uncrashed recreated the drone: again
        assert_eq!(s.due(Some(UObjectPtr(0x2000))), Some(rates()));
        // new rates: again on the same drone
        s.applied(a);
        s.set(FlightRates { kind: 0, ..rates() });
        assert_eq!(s.due(Some(a)).map(|r| r.kind), Some(0));
    }

    #[test]
    fn reapplied_after_a_preset() {
        let mut s = Wanted::default();
        let a = UObjectPtr(0x1000);
        s.set(rates());
        s.applied(a);
        s.reapply();
        assert_eq!(
            s.due(Some(a)),
            Some(rates()),
            "same drone, new build: again"
        );
    }
}
