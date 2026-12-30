use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use zvariant::{Type, as_value::optional as opt};

pub const UNKNOWN_TEMP: i16 = i16::MIN;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct FanSensor {
    pub kind: String,
    pub name: String,
    pub label: String,
    pub fans: Vec<String>,
    pub temps: Vec<u8>,
    pub speeds: Vec<u8>,
    pub temp_c: i16,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AvailableSensor {
    pub kind: String,
    pub name: String,
    pub label: String,
    pub temp_c: i16,
}

impl FanSensor {
    pub fn title(&self) -> String {
        sensor_title(&self.name, &self.label)
    }

    pub fn temp(&self) -> Option<i16> {
        (self.temp_c >= -273).then_some(self.temp_c)
    }

    pub fn same_source(&self, kind: &str, name: &str, label: &str) -> bool {
        self.kind == kind && self.name == name && self.label == label
    }
}

impl AvailableSensor {
    pub fn title(&self) -> String {
        sensor_title(&self.name, &self.label)
    }

    pub fn temp(&self) -> Option<i16> {
        (self.temp_c >= -273).then_some(self.temp_c)
    }
}

fn sensor_title(name: &str, label: &str) -> String {
    if label.is_empty() {
        name.to_owned()
    } else {
        format!("{name} · {label}")
    }
}

/// What ryukazed reports in one call, as an `a{sv}` dictionary. A field is
/// missing when the driver or this EC firmware doesn't expose it; clients
/// ignore keys they don't know.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, Type)]
#[zvariant(signature = "dict")]
#[serde(default)]
pub struct Status {
    /// EC firmware version, e.g. `17KKIMS1.115`.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub firmware: Option<String>,

    /// EC firmware build date as the driver prints it.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub firmware_date: Option<String>,

    /// CPU/GPU power preset: `eco`, `comfort`, `sport` or `turbo`, or
    /// `unspecified`/`unknown (N)` for values the driver can't name.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub shift_mode: Option<String>,

    /// The shift modes this firmware offers.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub shift_modes: Option<Vec<String>>,

    /// `auto`, `silent`, `basic` or `advanced`.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub fan_mode: Option<String>,

    /// The fan modes this firmware offers.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub fan_modes: Option<Vec<String>>,

    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub super_battery: Option<bool>,

    /// The CPU's energy-performance preferences cpufreq takes by name, for
    /// a scenario's `epp`; missing where its driver has none.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub epp_names: Option<Vec<String>>,

    /// Whether its driver takes a number, 0 to 255, for one as well.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub epp_numbers: Option<bool>,

    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub cooler_boost: Option<bool>,

    /// The scenario whose modes the EC is in, if any.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub scenario: Option<String>,

    /// The scenarios `NextScenario` steps through, in order.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub scenarios: Option<Vec<String>>,

    /// What the EC reads off the CPU, in °C.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub cpu_temp: Option<u8>,

    /// The GPU's temperature in °C as the EC sees it; 0 while it sleeps.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub gpu_temp: Option<u8>,

    /// Fan duty in percent. Outside advanced, where the EC layout is known,
    /// the speed both fans share: the EC runs them together.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub cpu_fan: Option<u8>,

    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub gpu_fan: Option<u8>,

    /// Fan speed off the tachometer; only on EC firmware with a known
    /// layout, and approximate.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub cpu_rpm: Option<u16>,

    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub gpu_rpm: Option<u16>,

    /// The curve the fan follows in the advanced fan mode, as (temps,
    /// speeds); see `fans::Curve`. Only where ryukaze can set curves.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub cpu_curve: Option<(Vec<u8>, Vec<u8>)>,

    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub gpu_curve: Option<(Vec<u8>, Vec<u8>)>,

    /// In advanced, ryukazed sets the speeds from the smoothed temperatures
    /// along the curves, rather than the EC stepping through them.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub adaptive_fans: Option<bool>,

    /// While adaptive, the GPU fan runs at least at the CPU curve's speed.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub gpu_fan_follows_cpu: Option<bool>,

    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub fan_sensors: Option<Vec<FanSensor>>,

    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub available_sensors: Option<Vec<AvailableSensor>>,

    /// ryukazed turns cooler boost on by itself when it gets hot.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub auto_cooler_boost: Option<bool>,

    /// The temperatures, °C, it comes on at; see `COOLER_BOOST_MARKS`.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub cooler_boost_cpu_c: Option<u8>,

    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub cooler_boost_gpu_c: Option<u8>,

    /// The integrated camera is on.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub webcam: Option<bool>,

    /// Where Fn sits next to Win: `left` or `right`.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub fn_key: Option<String>,

    /// The USB ports stay powered while the laptop is off.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub usb_share: Option<bool>,

    /// The mini-LED panel dims its backlight zones behind dark parts of
    /// the picture.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub local_dimming: Option<bool>,

    /// The keyboard light's profile shown, where ryukaze knows its
    /// controller and one is.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub keyboard_profile: Option<String>,

    /// The profiles `NextKeyboardProfile` steps through, in order.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub keyboard_profiles: Option<Vec<String>>,

    /// Those of them saved over D-Bus and kept on the disk, which
    /// `DeleteKeyboardProfile` takes.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub keyboard_saved_profiles: Option<Vec<String>>,

    /// The keyboard light's profile by scenario, for those with one of
    /// their own.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub keyboard_scenarios: Option<BTreeMap<String, String>>,

    /// What the power button's light follows: `profile`, `shift_mode` or
    /// `dgpu`.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub power_light: Option<String>,

    /// Following the shift mode, the power button shows the dGPU's colour
    /// for five seconds as it wakes.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub power_light_dgpu: Option<bool>,

    /// The power button's colours: a shift mode's, and `dgpu` for the
    /// dGPU's awake, `#rrggbb` or `off`.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub power_colors: Option<BTreeMap<String, String>>,

    /// The numpad dark while NumLock is off, but for NumLock itself.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub numpad_follows_numlock: Option<bool>,

    /// The lights beside the keys the laptop has, as profiles name them:
    /// `bar`, `logo`.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub lighting_parts: Option<Vec<String>>,

    /// An editor's profile on the keyboard, until the editor ends it or a
    /// new scenario does.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub keyboard_previewing: Option<bool>,

    /// The scenario applied when the laptop goes on AC, and on battery:
    /// `""` for none, `*` for modes the config gives it of its own.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub ac_scenario: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub battery_scenario: Option<String>,

    /// The settings the config sets, as it writes them (`charge_limit`,
    /// `fans.adaptive`, `profiles.ac`): it sets them again at every start,
    /// over what the window changed.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub config_keys: Option<Vec<String>>,

    /// power-profiles-daemon's profile goes with the shift mode, both ways;
    /// there while it runs.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub power_profiles_sync: Option<bool>,

    /// Where the panel hangs: `hybrid` (off the iGPU), `discrete` (off
    /// the dGPU) or `integrated` (the dGPU off).
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub gpu_mode: Option<String>,

    /// Where it will hang after a restart.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub gpu_mode_next: Option<String>,

    /// The GPU modes this laptop has.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub gpu_modes: Option<Vec<String>>,

    /// The discrete GPU of a hybrid laptop is awake, not runtime-suspended.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub dgpu_awake: Option<bool>,

    /// How long it has been asleep or awake, in seconds, as far as ryukazed
    /// has seen it.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub dgpu_for_secs: Option<u64>,

    /// While it's awake: the processes holding it open.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub dgpu_users: Option<Vec<String>>,

    /// A Mains supply is online.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub on_ac: Option<bool>,

    /// Percent.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub battery_level: Option<u8>,

    /// As the kernel says: `Charging`, `Discharging`, `Not charging`,
    /// `Full` or `Unknown`.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub battery_state: Option<String>,

    /// Watts going in or out.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub battery_watts: Option<f64>,

    /// Full charge now against the design's, percent.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub battery_health: Option<u8>,

    /// Battery charge end threshold in percent.
    #[serde(skip_serializing_if = "Option::is_none", with = "opt")]
    pub charge_limit: Option<u8>,
}

impl Status {
    /// What `ModesChanged` carries: the four modes, the scenario they make
    /// and the scenarios there are, and the keyboard light's profiles.
    pub fn modes(&self) -> Status {
        Status {
            shift_mode: self.shift_mode.clone(),
            fan_mode: self.fan_mode.clone(),
            super_battery: self.super_battery,
            cooler_boost: self.cooler_boost,
            local_dimming: self.local_dimming,
            scenario: self.scenario.clone(),
            scenarios: self.scenarios.clone(),
            keyboard_profile: self.keyboard_profile.clone(),
            keyboard_profiles: self.keyboard_profiles.clone(),
            ..Status::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zvariant::{LE, serialized::Context, to_bytes};

    #[test]
    fn missing_fields_round_trip() {
        let status = Status {
            shift_mode: Some("turbo".into()),
            charge_limit: Some(80),
            fan_sensors: Some(vec![FanSensor {
                kind: "thermal_zone".into(),
                name: "SEN3".into(),
                label: String::new(),
                fans: vec!["cpu".into(), "gpu".into()],
                temps: vec![40, 43, 46, 49, 53, 58],
                speeds: vec![0, 0, 32, 40, 48, 58, 72],
                temp_c: 45,
            }]),
            available_sensors: Some(vec![AvailableSensor {
                kind: "hwmon".into(),
                name: "nvme".into(),
                label: "Composite".into(),
                temp_c: 41,
            }]),
            ..Status::default()
        };
        let bytes = to_bytes(Context::new_dbus(LE, 0), &status).unwrap();
        let (decoded, _): (Status, _) = bytes.deserialize().unwrap();
        assert_eq!(decoded, status);
    }
}
