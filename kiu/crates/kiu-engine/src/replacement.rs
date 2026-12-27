//! Selection policy only. The adapter owns dispatch and snapshot isolation.
use std::collections::BTreeMap;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Disabled,
    #[default]
    Original,
    Shadow,
    Native,
    Automatic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Original,
    CompareIsolated,
    Native,
}

/// Facts about one installed implementation in the current session.
#[derive(Default, Clone, Copy)]
pub struct Support {
    pub isolated: bool,
    pub verified: bool,
    pub session_compatible: bool,
}

/// Keys are stable subsystem or function names. Unregistered keys use original code.
/// Build the next registry off-line and swap only at a quiescent boundary.
#[derive(Default)]
pub struct Registry(BTreeMap<String, (Mode, Support)>);

impl Registry {
    pub fn register(&mut self, name: impl Into<String>, mode: Mode, support: Support) {
        self.0.insert(name.into(), (mode, support));
    }

    pub fn route(&self, name: &str) -> Route {
        let Some(&(mode, support)) = self.0.get(name) else {
            return Route::Original;
        };
        match mode {
            Mode::Shadow if support.isolated && support.session_compatible => {
                Route::CompareIsolated
            }
            Mode::Automatic | Mode::Native if support.verified && support.session_compatible => {
                Route::Native
            }
            _ => Route::Original,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_requires_positive_evidence() {
        let mut registry = Registry::default();
        assert_eq!(registry.route("camera"), Route::Original);
        for mode in [
            Mode::Disabled,
            Mode::Original,
            Mode::Native,
            Mode::Automatic,
            Mode::Shadow,
        ] {
            for flags in 0..8 {
                let support = Support {
                    isolated: flags & 1 != 0,
                    verified: flags & 2 != 0,
                    session_compatible: flags & 4 != 0,
                };
                registry.register("camera", mode, support);
                let expected = match (flags, mode) {
                    (5 | 7, Mode::Shadow) => Route::CompareIsolated,
                    (6 | 7, Mode::Native | Mode::Automatic) => Route::Native,
                    _ => Route::Original,
                };
                assert_eq!(registry.route("camera"), expected);
            }
        }
    }
}
