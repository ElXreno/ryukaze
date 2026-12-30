//! /etc/ryukaze/config.toml. Every key is optional: what's unset, the
//! daemon leaves alone.

use std::{collections::BTreeMap, fmt, fs, io, path::Path};

use anyhow::{Context, Result, bail};
use ryukaze_core::{
    COOLER_BOOST_MARKS,
    epp::Epp,
    fans::{Curve, Fan},
    keyboard,
    lighting::{self, Color, Effect, Lighting, Origin, Part, Zone},
    power_supply::Source,
};
use serde::{Deserialize, Serialize};

use crate::{adaptive::Smoothing, boost};

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Battery charge end threshold in percent, set at start and whenever
    /// msi-ec binds.
    pub charge_limit: Option<u8>,

    /// The camera on or off at start. The EC turns it back on at power-up.
    pub webcam: Option<bool>,

    /// Where Fn sits next to Win, `left` or `right`, set at start: the BIOS
    /// sets it again from its Setup at every boot.
    pub fn_key: Option<String>,

    /// USB ports powered while the laptop is off, set at start. The EC
    /// keeps it.
    pub usb_share: Option<bool>,

    /// The mini-LED panel's local dimming, set at start and after sleep,
    /// where the EC has it.
    pub local_dimming: Option<bool>,

    /// Turbo is Apex on AC, where the EC has it: by a power profile, a
    /// scenario, at start and as the laptop goes on AC. Off AC Apex is
    /// turbo either way.
    pub apex_on_ac: bool,

    pub profiles: Profiles,

    /// Sets of modes to step through in this order (`NextScenario`, which
    /// MSI's Fn+F7 is for). None: silent, balanced and performance.
    pub scenarios: Vec<Scenario>,

    pub fans: Fans,

    pub cooler_boost: boost::Config,

    pub power_profiles_daemon: PowerProfilesDaemon,

    pub keyboard: Keyboard,

    /// Of the keys the window changes too, those this config sets, which
    /// it decides at every start.
    #[serde(skip)]
    pub set: Changes,

    /// The file as it was read, every key of it: what `ReadConfig` gives
    /// back.
    #[serde(skip)]
    pub file: toml::Table,
}

/// `over` laid on `under`: a table key by key, anything else whole.
pub fn lay(under: &mut toml::Table, over: toml::Table) {
    for (key, value) in over {
        match (under.get_mut(&key), value) {
            (Some(toml::Value::Table(under)), toml::Value::Table(over)) => lay(under, over),
            (_, value) => {
                under.insert(key, value);
            }
        }
    }
}

/// The keyboard's backlight, set at start, after sleep and whenever the
/// controller comes back.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Keyboard {
    /// The profile shown outside the scenarios with one of their own; the
    /// first if none is named.
    pub profile: Option<String>,

    /// What NextKeyboardProfile steps through, in this order.
    pub profiles: Vec<KeyboardProfile>,

    /// A profile by scenario, shown while the EC is in its modes.
    pub scenarios: BTreeMap<String, String>,

    /// The numpad dark while NumLock is off, but for NumLock itself.
    pub numpad_follows_numlock: bool,

    /// The power button's light: the profile's, or what it shows instead.
    pub power: PowerLight,
}

/// What the power button's light shows: the profile's, effect and all, or,
/// still over it, the shift mode's colour or whether the dGPU is awake.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PowerLight {
    pub follows: PowerFollows,
    /// For `shift_mode`: a colour a mode, eco green, comfort white, sport
    /// orange and turbo red unless told; a mode without one, the profile's.
    pub shift_modes: BTreeMap<String, KeyboardColor>,
    /// For `dgpu`: while it's awake, red unless told, and while it sleeps,
    /// the profile's unless told.
    pub dgpu_awake: Option<KeyboardColor>,
    pub dgpu_asleep: Option<KeyboardColor>,
    /// For `shift_mode`: the dGPU's colour for five seconds as it wakes.
    pub dgpu_waking: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerFollows {
    #[default]
    Profile,
    ShiftMode,
    Dgpu,
}

impl PowerFollows {
    pub const ALL: [PowerFollows; 3] = [Self::Profile, Self::ShiftMode, Self::Dgpu];

    /// As the config writes it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Profile => "profile",
            Self::ShiftMode => "shift_mode",
            Self::Dgpu => "dgpu",
        }
    }
}

impl PowerLight {
    /// The colour for `shift_mode`, if one.
    pub fn shift_mode(&self, shift_mode: &str) -> Option<Color> {
        if self.shift_modes.is_empty() {
            let standard = [
                ("eco", [0, 255, 0]),
                ("comfort", [255, 255, 255]),
                ("sport", [255, 96, 0]),
                ("turbo", [255, 0, 0]),
            ];
            return standard
                .into_iter()
                .find(|(mode, _)| *mode == shift_mode)
                .map(|(_, rgb)| Color(rgb));
        }
        self.shift_modes
            .get(shift_mode)
            .map(|&KeyboardColor(color)| color)
    }

    /// The colours a name: each shift mode's, and `dgpu` for the dGPU's
    /// awake, the standard ones where the config has none.
    pub fn colors(&self) -> BTreeMap<String, Color> {
        let modes = ["eco", "comfort", "sport", "turbo"];
        let mut colors: BTreeMap<String, Color> = if self.shift_modes.is_empty() {
            modes
                .into_iter()
                .filter_map(|mode| Some((mode.to_owned(), self.shift_mode(mode)?)))
                .collect()
        } else {
            self.shift_modes
                .iter()
                .map(|(mode, &KeyboardColor(color))| (mode.clone(), color))
                .collect()
        };
        if let Some(color) = self.dgpu(true) {
            colors.insert("dgpu".into(), color);
        }
        colors
    }

    /// The colour while the dGPU is awake; asleep, if one of its own.
    pub fn dgpu(&self, awake: bool) -> Option<Color> {
        if awake {
            Some(
                self.dgpu_awake
                    .map_or(Color([255, 0, 0]), |KeyboardColor(color)| color),
            )
        } else {
            self.dgpu_asleep.map(|KeyboardColor(color)| color)
        }
    }
}

/// One way to light the keyboard; written back as it was read, but for
/// what was left unset, for an editor to start from.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct KeyboardProfile {
    pub name: String,

    #[serde(default)]
    pub effect: EffectName,

    /// The keys without their own: still, breathing, or between flashes; a
    /// cycle or a wave goes through `colors`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<KeyboardColor>,

    /// How long a breath, or a round of the colours, takes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub period_ms: Option<u32>,

    /// In `breathe`, what the colour fades to and back from: black unless
    /// told.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fade_to: Option<KeyboardColor>,

    /// In `cycle` and `wave`, the colours gone through: the rainbow unless
    /// told.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub colors: Vec<KeyboardColor>,

    /// In `wave`: `out` of the origin (the default) or `in` to it, the
    /// origin `middle` (the default), `left`, `right`, `top` or `bottom`,
    /// and how wide a round of the colours lies, in percent of the board.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direction: Option<Direction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<OriginName>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wavelength: Option<u8>,

    /// In `reactive`, what a pressed key flashes, and for how long.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flash: Option<KeyboardColor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flash_ms: Option<u32>,

    /// Keys and groups of keys in their own colours, by name, still
    /// whatever the effects: a single key over a group, a smaller group
    /// over a larger one. `bar` and `logo` name the lights beside them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub keys: BTreeMap<String, KeyboardColor>,

    /// Parts of the board with an effect of their own, a later one over an
    /// earlier.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub zones: Vec<KeyboardZone>,
}

/// Keys, by name, with an effect of their own: what a profile takes, but
/// for still colours, which go in its `keys`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct KeyboardZone {
    pub keys: Vec<String>,
    pub effect: EffectName,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<KeyboardColor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub period_ms: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fade_to: Option<KeyboardColor>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub colors: Vec<KeyboardColor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direction: Option<Direction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<OriginName>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wavelength: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flash: Option<KeyboardColor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flash_ms: Option<u32>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EffectName {
    #[default]
    Static,
    Breathe,
    Cycle,
    Wave,
    Reactive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Out,
    In,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OriginName {
    Middle,
    Left,
    Right,
    Top,
    Bottom,
}

/// What a profile and a zone have in common: an effect and what it takes.
struct EffectFields<'a> {
    effect: EffectName,
    color: Option<KeyboardColor>,
    period_ms: Option<u32>,
    fade_to: Option<KeyboardColor>,
    colors: &'a [KeyboardColor],
    direction: Option<Direction>,
    origin: Option<OriginName>,
    wavelength: Option<u8>,
    flash: Option<KeyboardColor>,
    flash_ms: Option<u32>,
}

impl EffectFields<'_> {
    /// The effect, once checked: what it needs is there and in range, and
    /// nothing it has no use for is. Errors are for `whose`.
    fn effect(&self, whose: &str) -> Result<Effect, String> {
        use EffectName::*;
        let effect = self.effect;
        let only = |set: bool, name: &str, effects: &[EffectName], said: &str| {
            if set && !effects.contains(&effect) {
                Err(format!("{whose}: {name}: only for {said}"))
            } else {
                Ok(())
            }
        };
        only(
            self.period_ms.is_some(),
            "period_ms",
            &[Breathe, Cycle, Wave],
            "breathe, cycle and wave",
        )?;
        only(self.fade_to.is_some(), "fade_to", &[Breathe], "breathe")?;
        only(
            !self.colors.is_empty(),
            "colors",
            &[Cycle, Wave],
            "cycle and wave",
        )?;
        let waving = self.direction.is_some() || self.origin.is_some() || self.wavelength.is_some();
        only(waving, "direction, origin and wavelength", &[Wave], "wave")?;
        let flashing = self.flash.is_some() || self.flash_ms.is_some();
        only(flashing, "flash", &[Reactive], "reactive")?;
        if self.color.is_none() && matches!(effect, Static | Breathe | Reactive) {
            return Err(format!("{whose}: {effect:?} needs a color"));
        }

        let colors: Vec<Color> = if self.colors.is_empty() {
            lighting::RAINBOW.to_vec()
        } else if lighting::COLORS.contains(&self.colors.len()) {
            self.colors
                .iter()
                .map(|&KeyboardColor(color)| color)
                .collect()
        } else {
            return Err(format!(
                "{whose}: {} colors; from {} to {}",
                self.colors.len(),
                lighting::COLORS.start(),
                lighting::COLORS.end()
            ));
        };
        // Unset, the default, or longer if the colours need it.
        let period = |default: u32, shortest: u32| match self.period_ms {
            None => Ok(default.max(shortest)),
            Some(period) if (shortest..=*lighting::PERIODS_MS.end()).contains(&period) => {
                Ok(period)
            }
            Some(period) => Err(format!(
                "{whose}: period_ms {period} is outside {shortest}..{}",
                lighting::PERIODS_MS.end()
            )),
        };
        let round_shortest = lighting::shortest_period_ms(colors.len());
        Ok(match effect {
            Static => Effect::Static,
            Breathe => Effect::Breathe {
                period_ms: period(4000, *lighting::PERIODS_MS.start())?,
                fade_to: self
                    .fade_to
                    .map_or(Color::OFF, |KeyboardColor(color)| color),
            },
            Cycle => Effect::Cycle {
                period_ms: period(6000, round_shortest)?,
                colors,
            },
            Wave => {
                let wavelength = self
                    .wavelength
                    .unwrap_or(lighting::Wave::default().wavelength);
                if !lighting::WAVELENGTHS.contains(&wavelength) {
                    return Err(format!(
                        "{whose}: wavelength {wavelength} is outside {}..{}",
                        lighting::WAVELENGTHS.start(),
                        lighting::WAVELENGTHS.end()
                    ));
                }
                Effect::Wave {
                    period_ms: period(3000, round_shortest)?,
                    colors,
                    wave: lighting::Wave {
                        origin: match self.origin.unwrap_or(OriginName::Middle) {
                            OriginName::Middle => Origin::Middle,
                            OriginName::Left => Origin::Left,
                            OriginName::Right => Origin::Right,
                            OriginName::Top => Origin::Top,
                            OriginName::Bottom => Origin::Bottom,
                        },
                        inward: self.direction == Some(Direction::In),
                        wavelength,
                    },
                }
            }
            Reactive => {
                let KeyboardColor(flash) = self
                    .flash
                    .ok_or_else(|| format!("{whose}: reactive needs a flash"))?;
                let flash_ms = self.flash_ms.unwrap_or(500);
                if !lighting::FLASHES_MS.contains(&flash_ms) {
                    return Err(format!(
                        "{whose}: flash_ms {flash_ms} is outside {}..{}",
                        lighting::FLASHES_MS.start(),
                        lighting::FLASHES_MS.end()
                    ));
                }
                Effect::Reactive { flash, flash_ms }
            }
        })
    }
}

/// The keys and the lights beside them a list of names stands for.
fn named(
    names: impl IntoIterator<Item = impl AsRef<str>>,
    whose: &str,
) -> Result<(Vec<u8>, Vec<Part>), String> {
    let (mut keys, mut parts) = (Vec::new(), Vec::new());
    for name in names {
        let name = name.as_ref();
        if let Some(part) = Part::named(name) {
            parts.push(part);
            continue;
        }
        let named = keyboard::named(name)
            .ok_or_else(|| format!("{whose}: no key, group or light is called {name:?}"))?;
        keys.extend(named);
    }
    Ok((keys, parts))
}

impl KeyboardProfile {
    fn fields(&self) -> EffectFields<'_> {
        EffectFields {
            effect: self.effect,
            color: self.color,
            period_ms: self.period_ms,
            fade_to: self.fade_to,
            colors: &self.colors,
            direction: self.direction,
            origin: self.origin,
            wavelength: self.wavelength,
            flash: self.flash,
            flash_ms: self.flash_ms,
        }
    }

    /// The light it makes, once checked.
    pub fn lighting(&self) -> Result<Lighting, String> {
        let whose = format!("keyboard profile {:?}", self.name);
        let effect = self.fields().effect(&whose)?;
        let (mut keys, mut parts) = (Vec::new(), Vec::new());
        for (name, &KeyboardColor(color)) in &self.keys {
            let (named_keys, named_parts) = named([name], &whose)?;
            if !named_keys.is_empty() {
                keys.push((named_keys, color));
            }
            parts.extend(named_parts.into_iter().map(|part| (part, color)));
        }
        if self.zones.len() > lighting::ZONES {
            return Err(format!(
                "{whose}: {} zones; the controller holds {} besides the profile's",
                self.zones.len(),
                lighting::ZONES
            ));
        }
        let zones = self
            .zones
            .iter()
            .enumerate()
            .map(|(i, zone)| zone.zone(&format!("{whose}, zone {}", i + 1)))
            .collect::<Result<_, String>>()?;
        Ok(Lighting {
            effect,
            color: self.color.map(|KeyboardColor(color)| color),
            keys,
            parts,
            zones,
        })
    }
}

impl KeyboardZone {
    fn zone(&self, whose: &str) -> Result<Zone, String> {
        if self.effect == EffectName::Static {
            return Err(format!("{whose}: still colours go in the profile's keys"));
        }
        if self.keys.is_empty() {
            return Err(format!("{whose}: no keys"));
        }
        let fields = EffectFields {
            effect: self.effect,
            color: self.color,
            period_ms: self.period_ms,
            fade_to: self.fade_to,
            colors: &self.colors,
            direction: self.direction,
            origin: self.origin,
            wavelength: self.wavelength,
            flash: self.flash,
            flash_ms: self.flash_ms,
        };
        let (keys, parts) = named(&self.keys, whose)?;
        Ok(Zone {
            keys,
            parts,
            effect: fields.effect(whose)?,
            color: self.color.map(|KeyboardColor(color)| color),
        })
    }
}

/// The standard profiles, one an effect, there without a config.
const STANDARD: &str = r##"
[[profiles]]
name = "static"
color = "#ffffff"

[[profiles]]
name = "breathe"
effect = "breathe"
color = "#ffffff"

[[profiles]]
name = "cycle"
effect = "cycle"

[[profiles]]
name = "wave"
effect = "wave"

[[profiles]]
name = "reactive"
effect = "reactive"
color = "#202020"
flash = "#ffffff"
"##;

#[derive(Deserialize)]
struct Standard {
    profiles: Vec<KeyboardProfile>,
}

impl Keyboard {
    /// The standard profiles, each in place of the config's of its name if
    /// there is one, then the config's others: the profiles there are.
    pub fn all_profiles(&self) -> Vec<KeyboardProfile> {
        let Standard { mut profiles } = toml::from_str(STANDARD).expect("the standard profiles");
        for own in &self.profiles {
            match profiles
                .iter_mut()
                .find(|standard| standard.name == own.name)
            {
                Some(standard) => standard.clone_from(own),
                None => profiles.push(own.clone()),
            }
        }
        profiles
    }

    /// (scenario, profile) pairs.
    pub fn scenario_profiles(&self) -> Vec<(String, String)> {
        self.scenarios
            .iter()
            .map(|(scenario, profile)| (scenario.clone(), profile.clone()))
            .collect()
    }
}

/// A [`Color`] checked as it's parsed.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct KeyboardColor(pub Color);

impl TryFrom<String> for KeyboardColor {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        text.parse().map(KeyboardColor)
    }
}

impl From<KeyboardColor> for String {
    fn from(KeyboardColor(color): KeyboardColor) -> String {
        color.to_string()
    }
}

/// power-profiles-daemon's profile and the shift mode kept in step; see
/// `power_profiles`.
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PowerProfilesDaemon {
    pub sync: bool,
}

impl Default for PowerProfilesDaemon {
    fn default() -> Self {
        Self { sync: true }
    }
}

/// The advanced fan mode: the curves the fans follow (a fan without one
/// keeps the EC's own) and how.
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Fans {
    pub cpu: Option<FanCurve>,
    pub gpu: Option<FanCurve>,

    /// The daemon sets the speed, straight between the curve's dots at the
    /// smoothed temperature; off, the EC steps through the curve itself.
    pub adaptive: bool,

    /// While adaptive: the GPU fan runs at least as fast as the CPU's curve
    /// asks, as the EC's own modes have it. It would sit still otherwise
    /// while the dGPU sleeps.
    pub gpu_follows_cpu: bool,

    pub smoothing: Smoothing,

    pub sensors: Vec<FanSensor>,
}

impl Default for Fans {
    fn default() -> Self {
        Self {
            cpu: None,
            gpu: None,
            adaptive: true,
            gpu_follows_cpu: true,
            smoothing: Smoothing::default(),
            sensors: Vec::new(),
        }
    }
}

impl Fans {
    pub fn get(&self, fan: Fan) -> Option<Curve> {
        match fan {
            Fan::Cpu => self.cpu,
            Fan::Gpu => self.gpu,
        }
        .map(|FanCurve(curve)| curve)
    }

    pub fn is_empty(&self) -> bool {
        self.cpu.is_none() && self.gpu.is_none() && self.sensors.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SensorSource {
    ThermalZone(String),
    Hwmon { name: String, label: Option<String> },
}

impl fmt::Display for SensorSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ThermalZone(ty) => write!(f, "thermal_zone {ty}"),
            Self::Hwmon {
                name,
                label: Some(label),
            } => write!(f, "hwmon {name} ({label})"),
            Self::Hwmon { name, label: None } => write!(f, "hwmon {name}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(try_from = "RawFanSensor", into = "RawFanSensor")]
pub struct FanSensor {
    pub source: SensorSource,
    pub fans: Vec<Fan>,
    pub curve: Curve,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawFanSensor {
    #[serde(skip_serializing_if = "Option::is_none")]
    thermal_zone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hwmon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fans: Option<Vec<String>>,
    temps: Vec<u8>,
    speeds: Vec<u8>,
}

impl From<FanSensor> for RawFanSensor {
    fn from(sensor: FanSensor) -> Self {
        let (thermal_zone, hwmon, label) = match sensor.source {
            SensorSource::ThermalZone(tz) => (Some(tz), None, None),
            SensorSource::Hwmon { name, label } => (None, Some(name), label),
        };
        let all_fans = sensor.fans.len() == Fan::ALL.len()
            && Fan::ALL.iter().all(|fan| sensor.fans.contains(fan));
        let fans = (!all_fans).then(|| sensor.fans.iter().map(ToString::to_string).collect());
        Self {
            thermal_zone,
            hwmon,
            label,
            fans,
            temps: sensor.curve.temps.to_vec(),
            speeds: sensor.curve.speeds.to_vec(),
        }
    }
}

impl TryFrom<RawFanSensor> for FanSensor {
    type Error = String;

    fn try_from(raw: RawFanSensor) -> Result<Self, String> {
        let source = match (raw.thermal_zone, raw.hwmon, raw.label) {
            (Some(tz), None, None) => {
                let tz = tz.trim();
                if tz.is_empty() {
                    return Err("thermal_zone must not be empty".into());
                }
                SensorSource::ThermalZone(tz.to_owned())
            }
            (Some(_), None, Some(_)) => {
                return Err("label is only valid with hwmon".into());
            }
            (None, Some(name), label) => {
                let name = name.trim();
                if name.is_empty() {
                    return Err("hwmon must not be empty".into());
                }
                let label = match label {
                    Some(l) => {
                        let l = l.trim();
                        if l.is_empty() {
                            return Err("label must not be empty".into());
                        }
                        Some(l.to_owned())
                    }
                    None => None,
                };
                SensorSource::Hwmon {
                    name: name.to_owned(),
                    label,
                }
            }
            (Some(_), Some(_), _) => {
                return Err("set either thermal_zone or hwmon, not both".into());
            }
            (None, None, _) => {
                return Err("a fan sensor needs thermal_zone or hwmon".into());
            }
        };

        let fans = match raw.fans {
            None => Fan::ALL.to_vec(),
            Some(names) => {
                if names.is_empty() {
                    return Err("fans must not be empty".into());
                }
                let mut parsed = Vec::with_capacity(names.len());
                for name in names {
                    let fan = Fan::from_name(&name)
                        .ok_or_else(|| format!("unknown fan {name:?} (expected cpu or gpu)"))?;
                    if !parsed.contains(&fan) {
                        parsed.push(fan);
                    }
                }
                parsed
            }
        };

        let curve = Curve::new(&raw.temps, &raw.speeds)?;
        Ok(Self {
            source,
            fans,
            curve,
        })
    }
}

/// A [`Curve`] checked as it's parsed, so a bad one fails at start.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(try_from = "RawCurve", into = "RawCurve")]
pub struct FanCurve(pub Curve);

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawCurve {
    temps: Vec<u8>,
    speeds: Vec<u8>,
}

impl TryFrom<RawCurve> for FanCurve {
    type Error = String;

    fn try_from(raw: RawCurve) -> Result<Self, String> {
        Curve::new(&raw.temps, &raw.speeds).map(FanCurve)
    }
}

impl From<FanCurve> for RawCurve {
    fn from(FanCurve(curve): FanCurve) -> Self {
        Self {
            temps: curve.temps.to_vec(),
            speeds: curve.speeds.to_vec(),
        }
    }
}

/// What the window changed, kept in the state directory's settings.toml and
/// set at start over the config: the config's keys, in its shape, that the
/// setters change. Unset, the config's stands.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Changes {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub charge_limit: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub webcam: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fn_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usb_share: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_dimming: Option<bool>,
    #[serde(skip_serializing_if = "FanChanges::is_empty")]
    pub fans: FanChanges,
    #[serde(skip_serializing_if = "BoostChanges::is_empty")]
    pub cooler_boost: BoostChanges,
    #[serde(skip_serializing_if = "PpdChanges::is_empty")]
    pub power_profiles_daemon: PpdChanges,
    #[serde(skip_serializing_if = "KeyboardChanges::is_empty")]
    pub keyboard: KeyboardChanges,
    /// A profile a power source, a scenario's or none.
    #[serde(skip_serializing_if = "Profiles::is_empty")]
    pub profiles: Profiles,
    /// All of them, in order.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scenarios: Option<Vec<Scenario>>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PpdChanges {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct KeyboardChanges {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub numpad_follows_numlock: Option<bool>,
    /// What the power button's light follows, and whether, following the
    /// shift mode, it shows the dGPU waking.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power: Option<PowerFollows>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power_dgpu_waking: Option<bool>,
    /// Its colours, a shift mode's or `dgpu`'s.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub power_colors: BTreeMap<String, KeyboardColor>,
    /// A profile by scenario; `""`, none of its own.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub scenarios: BTreeMap<String, String>,
}

impl PpdChanges {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl KeyboardChanges {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct FanChanges {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu: Option<FanCurve>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu: Option<FanCurve>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adaptive: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_follows_cpu: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sensors: Option<Vec<FanSensor>>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct BoostChanges {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_c: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_c: Option<u8>,
}

impl FanChanges {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn curve(&mut self, fan: Fan) -> &mut Option<FanCurve> {
        match fan {
            Fan::Cpu => &mut self.cpu,
            Fan::Gpu => &mut self.gpu,
        }
    }
}

impl BoostChanges {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl Changes {
    /// Of these keys, the ones `table`, the config as written, sets, with
    /// the values they came to in `config`.
    fn set_in(config: &Config, table: &toml::Table) -> Self {
        let has = |path: &str| {
            let mut at = Some(table);
            let mut parts = path.split('.').peekable();
            while let Some(part) = parts.next() {
                let value = at.and_then(|table| table.get(part));
                if parts.peek().is_none() {
                    return value.is_some();
                }
                at = value.and_then(toml::Value::as_table);
            }
            false
        };
        let (fans, boost) = (&config.fans, &config.cooler_boost);
        Self {
            charge_limit: config.charge_limit,
            webcam: config.webcam,
            fn_key: config.fn_key.clone(),
            usb_share: config.usb_share,
            local_dimming: config.local_dimming,
            fans: FanChanges {
                cpu: fans.cpu,
                gpu: fans.gpu,
                adaptive: has("fans.adaptive").then_some(fans.adaptive),
                gpu_follows_cpu: has("fans.gpu_follows_cpu").then_some(fans.gpu_follows_cpu),
                sensors: has("fans.sensors").then(|| fans.sensors.clone()),
            },
            cooler_boost: BoostChanges {
                auto: has("cooler_boost.auto").then_some(boost.auto),
                cpu_c: has("cooler_boost.cpu_c").then_some(boost.cpu_c),
                gpu_c: has("cooler_boost.gpu_c").then_some(boost.gpu_c),
            },
            power_profiles_daemon: PpdChanges {
                sync: has("power_profiles_daemon.sync")
                    .then_some(config.power_profiles_daemon.sync),
            },
            keyboard: KeyboardChanges {
                numpad_follows_numlock: has("keyboard.numpad_follows_numlock")
                    .then_some(config.keyboard.numpad_follows_numlock),
                power: has("keyboard.power.follows").then_some(config.keyboard.power.follows),
                power_dgpu_waking: has("keyboard.power.dgpu_waking")
                    .then_some(config.keyboard.power.dgpu_waking),
                power_colors: config
                    .keyboard
                    .power
                    .shift_modes
                    .clone()
                    .into_iter()
                    .chain(
                        config
                            .keyboard
                            .power
                            .dgpu_awake
                            .map(|color| ("dgpu".to_owned(), color)),
                    )
                    .collect(),
                scenarios: config.keyboard.scenarios.clone(),
            },
            scenarios: has("scenarios").then(|| config.scenarios.clone()),
            profiles: Profiles {
                ac: has("profiles.ac").then(|| config.profiles.ac.clone().unwrap_or_default()),
                battery: has("profiles.battery")
                    .then(|| config.profiles.battery.clone().unwrap_or_default()),
            },
        }
    }

    /// The keys set, as the config writes them.
    pub fn keys(&self) -> Vec<String> {
        let (fans, boost) = (&self.fans, &self.cooler_boost);
        [
            ("charge_limit", self.charge_limit.is_some()),
            ("webcam", self.webcam.is_some()),
            ("fn_key", self.fn_key.is_some()),
            ("usb_share", self.usb_share.is_some()),
            ("local_dimming", self.local_dimming.is_some()),
            ("fans.cpu", fans.cpu.is_some()),
            ("fans.gpu", fans.gpu.is_some()),
            ("fans.adaptive", fans.adaptive.is_some()),
            ("fans.gpu_follows_cpu", fans.gpu_follows_cpu.is_some()),
            ("fans.sensors", fans.sensors.is_some()),
            ("cooler_boost.auto", boost.auto.is_some()),
            ("cooler_boost.cpu_c", boost.cpu_c.is_some()),
            ("cooler_boost.gpu_c", boost.gpu_c.is_some()),
            (
                "power_profiles_daemon.sync",
                self.power_profiles_daemon.sync.is_some(),
            ),
            (
                "keyboard.numpad_follows_numlock",
                self.keyboard.numpad_follows_numlock.is_some(),
            ),
            ("profiles.ac", self.profiles.ac.is_some()),
            ("profiles.battery", self.profiles.battery.is_some()),
            ("keyboard.power.follows", self.keyboard.power.is_some()),
            (
                "keyboard.power.dgpu_waking",
                self.keyboard.power_dgpu_waking.is_some(),
            ),
            ("scenarios", self.scenarios.is_some()),
        ]
        .into_iter()
        .filter(|&(_, set)| set)
        .map(|(key, _)| key.to_owned())
        .chain(
            self.keyboard
                .scenarios
                .keys()
                .map(|scenario| format!("keyboard.scenarios.{scenario}")),
        )
        .chain(
            self.keyboard
                .power_colors
                .keys()
                .map(|name| match name.as_str() {
                    "dgpu" => "keyboard.power.dgpu_awake".to_owned(),
                    mode => format!("keyboard.power.shift_modes.{mode}"),
                }),
        )
        .collect()
    }

    /// These as the config writes them, to lay over its file: the same
    /// keys, but the power button's light, flat here and under
    /// `keyboard.power` there.
    pub fn as_config(&self) -> toml::Table {
        let mut table = toml::Table::try_from(self).unwrap_or_default();
        let Some(toml::Value::Table(keyboard)) = table.get_mut("keyboard") else {
            return table;
        };
        let mut power = toml::Table::new();
        if let Some(follows) = keyboard.remove("power") {
            power.insert("follows".into(), follows);
        }
        if let Some(waking) = keyboard.remove("power_dgpu_waking") {
            power.insert("dgpu_waking".into(), waking);
        }
        if let Some(toml::Value::Table(colors)) = keyboard.remove("power_colors") {
            let mut modes = toml::Table::new();
            for (name, color) in colors {
                if name == "dgpu" {
                    power.insert("dgpu_awake".into(), color);
                } else {
                    modes.insert(name, color);
                }
            }
            if !modes.is_empty() {
                power.insert("shift_modes".into(), modes.into());
            }
        }
        if !power.is_empty() {
            keyboard.insert("power".into(), power.into());
        }
        // `""` is a scenario with no profile of its own: no key at all.
        if let Some(toml::Value::Table(scenarios)) = keyboard.get_mut("scenarios") {
            scenarios.retain(|_, profile| profile.as_str() != Some(""));
            if scenarios.is_empty() {
                keyboard.remove("scenarios");
            }
        }
        table
    }

    /// These but for the keys `set` has: the config's to decide.
    pub fn without(self, set: &Changes) -> Self {
        fn unless<T, U>(value: Option<T>, set: &Option<U>) -> Option<T> {
            if set.is_some() { None } else { value }
        }
        let (fans, boost) = (self.fans, self.cooler_boost);
        Self {
            charge_limit: unless(self.charge_limit, &set.charge_limit),
            webcam: unless(self.webcam, &set.webcam),
            fn_key: unless(self.fn_key, &set.fn_key),
            usb_share: unless(self.usb_share, &set.usb_share),
            local_dimming: unless(self.local_dimming, &set.local_dimming),
            fans: FanChanges {
                cpu: unless(fans.cpu, &set.fans.cpu),
                gpu: unless(fans.gpu, &set.fans.gpu),
                adaptive: unless(fans.adaptive, &set.fans.adaptive),
                gpu_follows_cpu: unless(fans.gpu_follows_cpu, &set.fans.gpu_follows_cpu),
                sensors: unless(fans.sensors, &set.fans.sensors),
            },
            cooler_boost: BoostChanges {
                auto: unless(boost.auto, &set.cooler_boost.auto),
                cpu_c: unless(boost.cpu_c, &set.cooler_boost.cpu_c),
                gpu_c: unless(boost.gpu_c, &set.cooler_boost.gpu_c),
            },
            power_profiles_daemon: PpdChanges {
                sync: unless(
                    self.power_profiles_daemon.sync,
                    &set.power_profiles_daemon.sync,
                ),
            },
            keyboard: KeyboardChanges {
                numpad_follows_numlock: unless(
                    self.keyboard.numpad_follows_numlock,
                    &set.keyboard.numpad_follows_numlock,
                ),
                power: unless(self.keyboard.power, &set.keyboard.power),
                power_dgpu_waking: unless(
                    self.keyboard.power_dgpu_waking,
                    &set.keyboard.power_dgpu_waking,
                ),
                power_colors: self
                    .keyboard
                    .power_colors
                    .into_iter()
                    .filter(|(name, _)| !set.keyboard.power_colors.contains_key(name))
                    .collect(),
                scenarios: self
                    .keyboard
                    .scenarios
                    .into_iter()
                    .filter(|(scenario, _)| !set.keyboard.scenarios.contains_key(scenario))
                    .collect(),
            },
            profiles: Profiles {
                ac: unless(self.profiles.ac, &set.profiles.ac),
                battery: unless(self.profiles.battery, &set.profiles.battery),
            },
            scenarios: unless(self.scenarios, &set.scenarios),
        }
    }

    /// The ones the config would take, the others dropped with what's wrong.
    pub fn checked(mut self) -> (Self, Vec<String>) {
        let mut wrong = Vec::new();
        if let Some(limit) = self.charge_limit
            && !(10..=100).contains(&limit)
        {
            wrong.push(format!("charge_limit {limit} is outside 10..100"));
            self.charge_limit = None;
        }
        if let Some(side) = &self.fn_key
            && !matches!(side.as_str(), "left" | "right")
        {
            wrong.push(format!("fn_key {side:?}: left or right"));
            self.fn_key = None;
        }
        let boost = &mut self.cooler_boost;
        for (key, mark) in [("cpu_c", &mut boost.cpu_c), ("gpu_c", &mut boost.gpu_c)] {
            if let Some(c) = *mark
                && !COOLER_BOOST_MARKS.contains(&c)
            {
                wrong.push(format!(
                    "cooler_boost.{key} {c} is outside {}..{}",
                    COOLER_BOOST_MARKS.start(),
                    COOLER_BOOST_MARKS.end()
                ));
                *mark = None;
            }
        }
        (self, wrong)
    }
}

/// What to switch the EC to when the laptop goes on AC or on battery.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Profiles {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ac: Option<Profile>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub battery: Option<Profile>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Profile {
    /// A scenario by name: its modes, under any set here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scenario: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shift_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fan_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub super_battery: Option<bool>,
    /// The CPU's energy-performance preference, held against whatever
    /// else writes one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub epp: Option<Epp>,
}

/// A [`Profile`] with a name, written out in full in the config: serde
/// can't flatten one into a struct that denies unknown fields.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shift_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fan_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub super_battery: Option<bool>,
    /// The CPU's energy-performance preference, held against whatever
    /// else writes one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub epp: Option<Epp>,
}

/// MSI Center's scenarios, for an EC without configured ones: (name, shift
/// mode, fan mode), super battery off. Those whose modes the EC lacks are
/// left out when the daemon starts.
pub const BUILT_IN_SCENARIOS: [(&str, &str, &str); 3] = [
    ("silent", "eco", "silent"),
    ("balanced", "comfort", "auto"),
    ("performance", "turbo", "auto"),
];

impl Scenario {
    pub fn modes(&self) -> Profile {
        Profile {
            scenario: None,
            shift_mode: self.shift_mode.clone(),
            fan_mode: self.fan_mode.clone(),
            super_battery: self.super_battery,
            epp: self.epp.clone(),
        }
    }
}

impl Config {
    /// A missing file is an empty config. Mode names can only be checked
    /// against the EC, so they're checked when applied.
    pub fn load(path: &Path) -> Result<Self> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(err).with_context(|| format!("reading {}", path.display())),
        };
        let mut config: Self =
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        let table: toml::Table =
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        config.set = Changes::set_in(&config, &table);
        config.file = table;
        if let Some(percent) = config.charge_limit
            && !(10..=100).contains(&percent)
        {
            bail!(
                "{}: charge_limit {percent} is outside 10..100",
                path.display()
            );
        }
        if let Some(side) = &config.fn_key
            && !matches!(side.as_str(), "left" | "right")
        {
            bail!(
                "{}: fn_key {side:?} is neither left nor right",
                path.display()
            );
        }
        for (i, scenario) in config.scenarios.iter().enumerate() {
            let name = &scenario.name;
            if name.trim().is_empty() {
                bail!("{}: scenario {} has no name", path.display(), i + 1);
            }
            if config.scenarios[..i]
                .iter()
                .any(|other| &other.name == name)
            {
                bail!("{}: two scenarios are called {name:?}", path.display());
            }
            if scenario.modes() == Profile::default() {
                bail!("{}: scenario {name:?} sets nothing", path.display());
            }
        }
        let names: Vec<&str> = if config.scenarios.is_empty() {
            BUILT_IN_SCENARIOS.iter().map(|(name, ..)| *name).collect()
        } else {
            config.scenarios.iter().map(|s| s.name.as_str()).collect()
        };
        for (source, profile) in [
            ("ac", &config.profiles.ac),
            ("battery", &config.profiles.battery),
        ] {
            if let Some(name) = profile.as_ref().and_then(|p| p.scenario.as_deref())
                && !names.contains(&name)
            {
                bail!(
                    "{}: profiles.{source}.scenario {name:?} is not one of: {}",
                    path.display(),
                    names.join(", ")
                );
            }
        }
        let keyboard = &config.keyboard;
        for (i, profile) in keyboard.profiles.iter().enumerate() {
            let name = &profile.name;
            if name.trim().is_empty() {
                bail!("{}: keyboard profile {} has no name", path.display(), i + 1);
            }
            if keyboard.profiles[..i]
                .iter()
                .any(|other| &other.name == name)
            {
                bail!(
                    "{}: two keyboard profiles are called {name:?}",
                    path.display()
                );
            }
            if let Err(err) = profile.lighting() {
                bail!("{}: {err}", path.display());
            }
        }
        let all_profiles = keyboard.all_profiles();
        let profile_names: Vec<&str> = all_profiles.iter().map(|p| p.name.as_str()).collect();
        let named_profiles = keyboard
            .profile
            .iter()
            .map(|profile| ("keyboard.profile".to_owned(), profile));
        let scenario_profiles = keyboard
            .scenarios
            .iter()
            .map(|(scenario, profile)| (format!("keyboard.scenarios.{scenario}"), profile));
        for (key, profile) in named_profiles.chain(scenario_profiles) {
            if !profile_names.contains(&profile.as_str()) {
                bail!(
                    "{}: {key} {profile:?} is not a keyboard profile: {}",
                    path.display(),
                    profile_names.join(", ")
                );
            }
        }
        for scenario in keyboard.scenarios.keys() {
            if !names.contains(&scenario.as_str()) {
                bail!(
                    "{}: keyboard.scenarios.{scenario} is not one of: {}",
                    path.display(),
                    names.join(", ")
                );
            }
        }
        let boost = &config.cooler_boost;
        for (key, mark) in [("cpu_c", boost.cpu_c), ("gpu_c", boost.gpu_c)] {
            if !COOLER_BOOST_MARKS.contains(&mark) {
                bail!(
                    "{}: cooler_boost.{key} {mark} is outside {}..{}",
                    path.display(),
                    COOLER_BOOST_MARKS.start(),
                    COOLER_BOOST_MARKS.end()
                );
            }
        }
        Ok(config)
    }
}

impl Profiles {
    pub fn get(&self, source: Source) -> Option<&Profile> {
        match source {
            Source::Ac => self.ac.as_ref(),
            Source::Battery => self.battery.as_ref(),
        }
    }

    pub fn get_mut(&mut self, source: Source) -> &mut Option<Profile> {
        match source {
            Source::Ac => &mut self.ac,
            Source::Battery => &mut self.battery,
        }
    }

    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(text: &str) -> Result<Config> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, text).unwrap();
        Config::load(&path)
    }

    #[test]
    fn reads_profiles() {
        let config = load(
            r#"
            charge_limit = 80

            [profiles.ac]
            shift_mode = "turbo"

            [profiles.battery]
            shift_mode = "eco"
            super_battery = true
            "#,
        )
        .unwrap();
        assert_eq!(config.charge_limit, Some(80));
        let ac = config.profiles.get(Source::Ac).unwrap();
        assert_eq!(ac.shift_mode.as_deref(), Some("turbo"));
        assert_eq!(ac.fan_mode, None);
        let battery = config.profiles.get(Source::Battery).unwrap();
        assert_eq!(battery.super_battery, Some(true));
    }

    #[test]
    fn missing_file_is_empty() {
        let config = Config::load(Path::new("/nonexistent/ryukaze.toml")).unwrap();
        assert_eq!(config.charge_limit, None);
        assert!(config.profiles.get(Source::Ac).is_none());
    }

    #[test]
    fn rejects_typos_and_bad_limits() {
        assert!(load("[profiles.ac]\nshift = \"turbo\"\n").is_err());
        assert!(load("charge_limit = 5\n").is_err());
        assert!(load("fn_key = \"middle\"\n").is_err());
        assert!(load("fn_key = \"left\"\nwebcam = false\n").is_ok());
        assert!(load("[cooler_boost]\ncpu_c = 40\n").is_err());
        assert!(load("[cooler_boost]\ngpu_c = 80\n").is_ok());
        assert!(load("").unwrap().power_profiles_daemon.sync);
        assert!(
            !load("[power_profiles_daemon]\nsync = false\n")
                .unwrap()
                .power_profiles_daemon
                .sync
        );
    }

    #[test]
    fn reads_scenarios_in_order() {
        let config = load(
            r#"
            [[scenarios]]
            name = "quiet"
            shift_mode = "eco"
            fan_mode = "silent"

            [[scenarios]]
            name = "games"
            shift_mode = "turbo"
            "#,
        )
        .unwrap();
        let names: Vec<_> = config.scenarios.iter().map(|s| &s.name[..]).collect();
        assert_eq!(names, ["quiet", "games"]);
        assert_eq!(config.scenarios[1].modes().fan_mode, None);
        assert!(load("").unwrap().scenarios.is_empty());

        assert!(load("[[scenarios]]\nname = \"a\"\n").is_err());
        assert!(load("[[scenarios]]\nname = \" \"\nshift_mode = \"eco\"\n").is_err());
        assert!(
            load("[[scenarios]]\nname = \"a\"\nshift_mode = \"eco\"\n[[scenarios]]\nname = \"a\"\nshift_mode = \"turbo\"\n")
                .is_err()
        );
    }

    #[test]
    fn reads_the_cpu_preference_as_a_name_or_a_number() {
        let config = load(
            "[[scenarios]]\nname = \"games\"\nshift_mode = \"turbo\"\nepp = 132\n[profiles.battery]\nepp = \"power\"\n",
        )
        .unwrap();
        assert_eq!(config.scenarios[0].epp, Some(Epp::Raw(132)));
        let battery = config.profiles.get(Source::Battery).unwrap();
        assert_eq!(battery.epp, Some(Epp::Named("power".into())));
        assert!(load("[profiles.ac]\nepp = 256\n").is_err());
    }

    #[test]
    fn profiles_name_scenarios_there_are() {
        // The built-in ones, without any configured.
        let config =
            load("[profiles.battery]\nscenario = \"silent\"\nsuper_battery = true\n").unwrap();
        let battery = config.profiles.get(Source::Battery).unwrap();
        assert_eq!(battery.scenario.as_deref(), Some("silent"));
        assert!(load("[profiles.ac]\nscenario = \"games\"\n").is_err());

        // The configured ones then, not the built-in.
        let games = "[[scenarios]]\nname = \"games\"\nshift_mode = \"turbo\"\n";
        assert!(load(&format!("{games}[profiles.ac]\nscenario = \"games\"\n")).is_ok());
        let err = load(&format!("{games}[profiles.ac]\nscenario = \"silent\"\n")).unwrap_err();
        assert!(format!("{err:#}").contains("not one of: games"), "{err:#}");
    }

    #[test]
    fn reads_fan_curves() {
        let config = load(
            r#"
            [fans.cpu]
            temps = [55, 62, 69, 76, 83, 90]
            speeds = [0, 30, 35, 40, 50, 60, 100]
            "#,
        )
        .unwrap();
        let cpu = config.fans.get(Fan::Cpu).unwrap();
        assert_eq!(cpu.speeds[6], 100);
        assert!(config.fans.get(Fan::Gpu).is_none());
        // Adaptive, with the GPU fan helping, unless told otherwise.
        assert!(config.fans.adaptive && config.fans.gpu_follows_cpu);
    }

    #[test]
    fn the_documented_example_parses() {
        let page = include_str!("../../../docs/config.md");
        let example = page
            .split("```toml\n")
            .filter_map(|block| block.split_once("```").map(|(toml, _)| toml))
            .find(|toml| toml.contains("[profiles."))
            .expect("a config example in docs/config.md");
        let config = load(example).unwrap();
        assert_eq!(config.charge_limit, Some(80));
        assert_eq!(config.fn_key.as_deref(), Some("left"));
        assert!(config.profiles.get(Source::Battery).is_some());
        assert!(config.fans.get(Fan::Cpu).is_some());
        assert_eq!(config.scenarios.len(), 2);
        let ac = config.profiles.get(Source::Ac).unwrap();
        assert_eq!(ac.scenario.as_deref(), Some("games"));
        assert!(config.power_profiles_daemon.sync);
        assert!(config.keyboard.numpad_follows_numlock);
        assert_eq!(config.keyboard.profiles.len(), 5);
    }

    #[test]
    fn reads_keyboard_profiles() {
        let config = load(
            r##"
            [keyboard]
            profile = "breathe"

            [keyboard.scenarios]
            performance = "rainbow"

            [[keyboard.profiles]]
            name = "orange"
            color = "#ff6000"
            keys = { wasd = "#ff0000", f7 = "off" }

            [[keyboard.profiles]]
            name = "breathe"
            effect = "breathe"
            color = "#ff6000"

            [[keyboard.profiles]]
            name = "rainbow"
            effect = "wave"
            period_ms = 2500

            [[keyboard.profiles]]
            name = "typing"
            effect = "reactive"
            color = "#301000"
            flash = "#ffffff"
            "##,
        )
        .unwrap();
        let lightings: Vec<(String, Lighting)> = config
            .keyboard
            .profiles
            .iter()
            .map(|profile| (profile.name.clone(), profile.lighting().unwrap()))
            .collect();
        let names: Vec<&str> = lightings.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["orange", "breathe", "rainbow", "typing"]);
        assert_eq!(lightings[0].1.effect, Effect::Static);
        assert_eq!(
            lightings[0].1.keys,
            [
                (vec![0x40], Color::OFF),
                (vec![0x1a, 0x04, 0x16, 0x07], Color([255, 0, 0]))
            ]
        );
        assert_eq!(
            lightings[1].1.effect,
            Effect::Breathe {
                period_ms: 4000,
                fade_to: Color::OFF
            }
        );
        assert_eq!(
            lightings[2].1.effect,
            Effect::Wave {
                period_ms: 2500,
                colors: lighting::RAINBOW.to_vec(),
                wave: lighting::Wave::default()
            }
        );
        let flash = Color([255; 3]);
        assert_eq!(
            lightings[3].1,
            Lighting {
                effect: Effect::Reactive {
                    flash,
                    flash_ms: 500
                },
                color: Some(Color([0x30, 0x10, 0])),
                keys: Vec::new(),
                parts: Vec::new(),
                zones: Vec::new(),
            }
        );
        assert_eq!(
            config.keyboard.scenario_profiles(),
            [("performance".to_owned(), "rainbow".to_owned())]
        );

        let one = |profile: &str| load(&format!("[[keyboard.profiles]]\nname = \"p\"\n{profile}"));
        assert!(one("color = \"#ff6000\"\n").is_ok());
        for bad in [
            // Still and breathing need a colour, flashing a flash.
            "",
            "effect = \"breathe\"\n",
            "effect = \"reactive\"\ncolor = \"#301000\"\n",
            // Too quick, and what an effect has no use for.
            "effect = \"wave\"\nperiod_ms = 500\n",
            "color = \"#ff6000\"\nperiod_ms = 4000\n",
            "effect = \"cycle\"\nflash = \"#ffffff\"\n",
            "effect = \"sparkle\"\n",
            "color = \"#ff6000\"\nkeys = { home = \"off\" }\n",
        ] {
            assert!(one(bad).is_err(), "{bad}");
        }
        assert!(load("[keyboard]\nprofile = \"none\"\n").is_err());
        // The standard ones without a config of their own.
        assert!(load("[keyboard]\nprofile = \"wave\"\n").is_ok());
        assert!(load("[keyboard.scenarios]\nsilent = \"none\"\n").is_err());
        let twice = "[[keyboard.profiles]]\nname = \"p\"\neffect = \"cycle\"\n";
        assert!(load(&twice.repeat(2)).is_err());
        assert!(load(&format!("{twice}[keyboard.scenarios]\nloud = \"p\"\n")).is_err());
    }

    #[test]
    fn knows_what_it_sets_of_what_the_window_changes() {
        let config = load("charge_limit = 80\n[fans]\nadaptive = false\n").unwrap();
        let set = &config.set;
        assert_eq!(set.charge_limit, Some(80));
        assert_eq!(set.fans.adaptive, Some(false));
        assert_eq!(set.fans.gpu_follows_cpu, None);
        assert_eq!(set.cooler_boost.auto, None);
        let window = Changes {
            charge_limit: Some(60),
            webcam: Some(true),
            fans: FanChanges {
                adaptive: Some(true),
                gpu_follows_cpu: Some(true),
                ..FanChanges::default()
            },
            ..Changes::default()
        };
        let kept = window.without(set);
        assert_eq!(kept.charge_limit, None);
        assert_eq!(kept.webcam, Some(true));
        assert_eq!(kept.fans.adaptive, None);
        assert_eq!(kept.fans.gpu_follows_cpu, Some(true));
        // Written in the config's shape, only what's there.
        assert_eq!(
            toml::to_string(&kept).unwrap(),
            "webcam = true\n\n[fans]\ngpu_follows_cpu = true\n"
        );
    }

    #[test]
    fn colours_the_power_button() {
        let standard = load("").unwrap().keyboard.power;
        assert_eq!(standard.follows, PowerFollows::Profile);
        assert_eq!(standard.shift_mode("eco"), Some(Color([0, 255, 0])));
        assert_eq!(standard.shift_mode("warp"), None);
        assert_eq!(standard.dgpu(true), Some(Color([255, 0, 0])));
        assert_eq!(standard.dgpu(false), None);
        let own = load(
            "[keyboard.power]\nfollows = \"dgpu\"\nshift_modes = { turbo = \"#ff00ff\" }\ndgpu_asleep = \"off\"\ndgpu_waking = true\n",
        )
        .unwrap();
        let power = own.keyboard.power;
        assert_eq!(power.follows, PowerFollows::Dgpu);
        assert_eq!(power.shift_mode("turbo"), Some(Color([255, 0, 255])));
        assert_eq!(power.shift_mode("eco"), None);
        assert_eq!(power.dgpu(false), Some(Color::OFF));
        assert!(power.dgpu_waking && !standard.dgpu_waking);
        assert!(
            own.set
                .keys()
                .contains(&"keyboard.power.follows".to_owned())
        );
        assert!(load("[keyboard.power]\nfollows = \"moon\"\n").is_err());
    }

    /// The light bar and the logo are named among the keys: still in their
    /// own colours, or in a zone, or else with the profile.
    #[test]
    fn names_the_light_bar_and_the_logo_among_the_keys() {
        let lighting = |toml: &str| toml::from_str::<KeyboardProfile>(toml).unwrap().lighting();
        let green = Color([0, 0xff, 0]);
        let own = lighting(
            "name = \"a\"\neffect = \"cycle\"\n[keys]\nlogo = \"#00ff00\"\nwasd = \"#00ff00\"\n",
        )
        .unwrap();
        assert_eq!(own.parts, vec![(Part::Logo, green)]);
        assert_eq!(own.keys, vec![(vec![0x1a, 0x04, 0x16, 0x07], green)]);
        let zoned = lighting(
            "name = \"a\"\ncolor = \"#ff0000\"\n[[zones]]\nkeys = [\"bar\", \"numpad\"]\neffect = \"breathe\"\ncolor = \"#00ff00\"\n",
        )
        .unwrap();
        assert_eq!(zoned.zones[0].parts, vec![Part::Bar]);
        assert_eq!(zoned.zones[0].keys.len(), 17);
        let only_bar = lighting(
            "name = \"a\"\ncolor = \"#ff0000\"\n[[zones]]\nkeys = [\"bar\"]\neffect = \"cycle\"\n",
        )
        .unwrap();
        assert!(only_bar.zones[0].keys.is_empty());
        assert!(
            lighting("name = \"a\"\ncolor = \"#ff0000\"\n[keys]\nlid = \"#ffffff\"\n").is_err()
        );
        // No longer fields of their own.
        assert!(toml::from_str::<KeyboardProfile>("name = \"a\"\nbar = \"#ff0000\"\n").is_err());
    }

    #[test]
    fn has_a_standard_profile_an_effect() {
        let names = |config: &Config| -> Vec<String> {
            let profiles = config.keyboard.all_profiles();
            for profile in &profiles {
                profile.lighting().unwrap();
            }
            profiles.into_iter().map(|profile| profile.name).collect()
        };
        let standard = ["static", "breathe", "cycle", "wave", "reactive"];
        assert_eq!(names(&load("").unwrap()), standard);
        // The config's in place of the standard of its name, its others after.
        let config = load(
            "[[keyboard.profiles]]\nname = \"mine\"\ncolor = \"#00ff00\"\n\n[[keyboard.profiles]]\nname = \"static\"\ncolor = \"#ff6000\"\n",
        )
        .unwrap();
        assert_eq!(names(&config), [&standard[..], &["mine"]].concat());
        let all = config.keyboard.all_profiles();
        assert_eq!(
            all[0].color.map(|KeyboardColor(c)| c),
            Some(Color([255, 96, 0]))
        );
    }

    /// Written back for KeyboardProfile as it was read, unset fields left
    /// out, and read again the same.
    #[test]
    fn writes_a_profile_back() {
        let config = load(
            r##"
            [[keyboard.profiles]]
            name = "split"
            effect = "wave"
            colors = ["#ff0000", "#0000ff"]
            origin = "left"
            keys = { wasd = "#ffffff", "102nd" = "off" }

            [[keyboard.profiles.zones]]
            keys = ["numpad"]
            effect = "breathe"
            color = "#ff6000"
            "##,
        )
        .unwrap();
        let profile = &config.keyboard.profiles[0];
        let written = toml::to_string(profile).unwrap();
        assert_eq!(
            written,
            "name = \"split\"\neffect = \"wave\"\ncolors = [\"#ff0000\", \"#0000ff\"]\norigin = \"left\"\n\n[keys]\n102nd = \"off\"\nwasd = \"#ffffff\"\n\n[[zones]]\nkeys = [\"numpad\"]\neffect = \"breathe\"\ncolor = \"#ff6000\"\n"
        );
        let again: KeyboardProfile = toml::from_str(&written).unwrap();
        assert_eq!(again.lighting(), profile.lighting());
    }

    /// What the window's editor sends to PreviewKeyboardProfile, as its TOML
    /// writer lays it out: the keys sorted, tables last.
    #[test]
    fn reads_what_the_editor_writes() {
        let still = "color = \"#ffffff\"\nname = \"custom\"\n\n[keys]\n102nd = \"#ff0000\"\na = \"#ff0000\"\n";
        let wave = "colors = [\"#0000ff\", \"#ff0000\"]\ndirection = \"in\"\neffect = \"wave\"\nname = \"custom\"\norigin = \"left\"\nperiod_ms = 4000\n\n[keys]\nw = \"#ff0000\"\n";
        for profile in [still, wave] {
            let profile: KeyboardProfile = toml::from_str(profile).unwrap();
            let lighting = profile.lighting().unwrap();
            assert_eq!(
                lighting.keys.len(),
                if profile.colors.is_empty() { 2 } else { 1 }
            );
        }
    }

    #[test]
    fn reads_effect_options_and_zones() {
        let config = load(
            r##"
            [[keyboard.profiles]]
            name = "split"
            color = "#ff6000"

            [[keyboard.profiles.zones]]
            keys = ["numpad", "arrows"]
            effect = "breathe"
            color = "#ff6000"
            fade_to = "#0040ff"

            [[keyboard.profiles.zones]]
            keys = ["letters"]
            effect = "wave"
            colors = ["#ff0000", "#0000ff"]
            direction = "in"
            origin = "left"
            wavelength = 60
            "##,
        )
        .unwrap();
        let split = &config.keyboard.profiles[0].lighting().unwrap();
        assert_eq!(split.effect, Effect::Static);
        assert_eq!(split.zones.len(), 2);
        assert_eq!(split.zones[0].keys.len(), 17 + 4);
        assert_eq!(
            split.zones[0].effect,
            Effect::Breathe {
                period_ms: 4000,
                fade_to: Color([0, 0x40, 0xff])
            }
        );
        assert_eq!(
            split.zones[1].effect,
            Effect::Wave {
                period_ms: 3000,
                colors: vec![Color([255, 0, 0]), Color([0, 0, 255])],
                wave: lighting::Wave {
                    origin: Origin::Left,
                    inward: true,
                    wavelength: 60
                }
            }
        );

        let zone = |zone: &str| {
            load(&format!(
                "[[keyboard.profiles]]\nname = \"p\"\ncolor = \"#ff6000\"\n[[keyboard.profiles.zones]]\n{zone}"
            ))
        };
        assert!(zone("keys = [\"wasd\"]\neffect = \"cycle\"\n").is_ok());
        for bad in [
            // Still keys go in the profile's keys; a zone needs keys.
            "keys = [\"wasd\"]\neffect = \"static\"\ncolor = \"#ffffff\"\n",
            "keys = []\neffect = \"cycle\"\n",
            "keys = [\"home\"]\neffect = \"cycle\"\n",
            // Options for other effects, or out of range.
            "keys = [\"wasd\"]\neffect = \"cycle\"\nfade_to = \"#ffffff\"\n",
            "keys = [\"wasd\"]\neffect = \"cycle\"\norigin = \"left\"\n",
            "keys = [\"wasd\"]\neffect = \"wave\"\nwavelength = 0\n",
            "keys = [\"wasd\"]\neffect = \"wave\"\ncolors = [\"#ffffff\"]\n",
            "keys = [\"wasd\"]\neffect = \"wave\"\norigin = \"centre\"\n",
        ] {
            assert!(zone(bad).is_err(), "{bad}");
        }
        // Eight colours need a longer round than the rainbow.
        let eight = "colors = [\"#ff0000\", \"#00ff00\", \"#0000ff\", \"#ffff00\", \"#00ffff\", \"#ff00ff\", \"#ffffff\", \"#ff6000\"]\n";
        assert!(
            zone(&format!(
                "keys = [\"wasd\"]\neffect = \"cycle\"\nperiod_ms = 2000\n{eight}"
            ))
            .is_err()
        );
        assert!(
            zone(&format!(
                "keys = [\"wasd\"]\neffect = \"cycle\"\nperiod_ms = 3000\n{eight}"
            ))
            .is_ok()
        );
        let nine = "[[keyboard.profiles.zones]]\nkeys = [\"wasd\"]\neffect = \"cycle\"\n".repeat(9);
        assert!(
            load(&format!(
                "[[keyboard.profiles]]\nname = \"p\"\ncolor = \"#ff6000\"\n{nine}"
            ))
            .is_err()
        );
    }

    #[test]
    fn reads_fan_options() {
        let config = load(
            r#"
            [fans]
            adaptive = false
            gpu_follows_cpu = false

            [fans.smoothing]
            fall_secs = 30
            "#,
        )
        .unwrap();
        assert!(!config.fans.adaptive && !config.fans.gpu_follows_cpu);
        assert_eq!(config.fans.smoothing.fall_secs, 30.0);
        assert_eq!(config.fans.smoothing.rise_secs, 10.0);
    }

    #[test]
    fn rejects_bad_curves_at_load() {
        // Slower when hotter.
        let err = load(
            "[fans.gpu]\ntemps = [55, 60, 65, 70, 75, 80]\nspeeds = [0, 48, 55, 30, 68, 77, 85]\n",
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("must not fall"), "{err:#}");
        assert!(load("[fans.cpu]\ntemps = [50]\nspeeds = [0]\n").is_err());
    }

    #[test]
    fn parses_extra_fan_sensors_and_rejects_bad_ones() {
        let config = load(
            r#"
            [[fans.sensors]]
            thermal_zone = "SEN3"
            temps = [42, 45, 48, 51, 55, 60]
            speeds = [0, 0, 30, 38, 46, 55, 70]

            [[fans.sensors]]
            hwmon = "spd5118"
            label = "DIMM"
            fans = ["cpu"]
            temps = [50, 55, 60, 65, 70, 75]
            speeds = [0, 0, 30, 40, 50, 60, 80]
            "#,
        )
        .unwrap();
        assert_eq!(config.fans.sensors.len(), 2);
        assert_eq!(
            config.fans.sensors[0].source,
            SensorSource::ThermalZone("SEN3".into())
        );
        assert_eq!(config.fans.sensors[0].fans, vec![Fan::Cpu, Fan::Gpu]);
        assert_eq!(
            config.fans.sensors[1].source,
            SensorSource::Hwmon {
                name: "spd5118".into(),
                label: Some("DIMM".into()),
            }
        );
        assert_eq!(config.fans.sensors[1].fans, vec![Fan::Cpu]);
        assert!(!config.fans.is_empty());
        assert!(config.set.keys().contains(&"fans.sensors".to_owned()));

        let written = toml::to_string(&config.set).unwrap();
        let reparsed = load(&written).unwrap();
        assert_eq!(reparsed.fans.sensors, config.fans.sensors);

        let base = "temps = [42, 45, 48, 51, 55, 60]\nspeeds = [0, 0, 30, 38, 46, 55, 70]\n";
        assert!(load(&format!("[[fans.sensors]]\n{base}")).is_err());
        assert!(
            load(&format!(
                "[[fans.sensors]]\nthermal_zone = \"SEN3\"\nhwmon = \"x\"\n{base}"
            ))
            .is_err()
        );
        assert!(
            load(&format!(
                "[[fans.sensors]]\nthermal_zone = \"SEN3\"\nlabel = \"x\"\n{base}"
            ))
            .is_err()
        );
        assert!(
            load(&format!(
                "[[fans.sensors]]\nthermal_zone = \"SEN3\"\nfans = [\"aux\"]\n{base}"
            ))
            .is_err()
        );
        assert!(
            load(&format!(
                "[[fans.sensors]]\nthermal_zone = \"SEN3\"\nfans = []\n{base}"
            ))
            .is_err()
        );
    }
}
