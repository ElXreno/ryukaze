//! The adaptive side of the advanced fan mode: ryukazed, not the EC,
//! picks the speed. It smooths each temperature, reads the speed off the
//! curve straight between its dots, and writes that into the EC's table
//! as a flat line with a step to full on top, so fans left on their own
//! (the daemon stopped) still speed up when it gets hot.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use ryukaze_core::{
    AvailableSensor, UNKNOWN_TEMP,
    fans::{Curve, Fan},
};
use serde::Deserialize;
use tracing::{info, warn};

use crate::config::{FanSensor, SensorSource};

/// Where a curve's first dot sits; dot `i` sits at `temps[i - 1]`. The
/// window's editor draws them there too.
pub const FIRST_DOT: f32 = 20.0;

/// The speed `curve` asks for at `temp`, straight between its dots.
pub fn speed_at(curve: &Curve, temp: f32) -> f32 {
    let dots = std::iter::once(FIRST_DOT)
        .chain(curve.temps.iter().map(|&temp| f32::from(temp)))
        .zip(curve.speeds.iter().map(|&speed| f32::from(speed)));
    let mut below = None;
    for (at, speed) in dots {
        if temp <= at {
            return match below {
                None => speed,
                Some((from, low)) => low + (speed - low) * (temp - from) / (at - from),
            };
        }
        below = Some((at, speed));
    }
    f32::from(curve.speeds[6])
}

/// How the temperatures are smoothed before they meet the curves.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Smoothing {
    /// Time constant while it heats up, in seconds.
    pub rise_secs: f32,
    /// Time constant while it cools down; longer, so the fans don't drop
    /// the moment a burst of load ends.
    pub fall_secs: f32,
    /// A reading at or past this (°C) goes through unsmoothed.
    pub panic_c: u8,
}

impl Default for Smoothing {
    fn default() -> Self {
        Self {
            rise_secs: 10.0,
            fall_secs: 60.0,
            panic_c: 90,
        }
    }
}

/// Exponential smoothing, quicker up than down: a spike barely moves it,
/// a climb that lasts comes through.
#[derive(Debug, Default, Clone, Copy)]
pub struct Smoothed {
    value: Option<f32>,
}

impl Smoothed {
    /// Feeds a reading taken `dt` seconds after the last one; returns what
    /// the curve should see.
    pub fn update(&mut self, reading: f32, dt: f32, smoothing: &Smoothing) -> f32 {
        let value = match self.value {
            None => reading,
            Some(value) => {
                let tau = if reading > value {
                    smoothing.rise_secs
                } else {
                    smoothing.fall_secs
                };
                let alpha = if tau <= 0.0 {
                    1.0
                } else {
                    1.0 - (-dt / tau).exp()
                };
                value + (reading - value) * alpha
            }
        };
        self.value = Some(value);
        if reading >= f32::from(smoothing.panic_c) {
            reading
        } else {
            value
        }
    }
}

/// Where the EC goes to full by itself if the daemon isn't there to.
fn full_from(fan: Fan) -> u8 {
    match fan {
        Fan::Cpu => 90,
        Fan::Gpu => 85,
    }
}

/// The table that holds `fan` at `speed` percent, with the step to full
/// on top.
pub fn hold(fan: Fan, speed: u8) -> Curve {
    let speed = speed.min(100);
    let top = full_from(fan);
    Curve {
        temps: [top - 5, top - 4, top - 3, top - 2, top - 1, top],
        speeds: [speed, speed, speed, speed, speed, speed, 100],
    }
}

#[derive(Debug)]
pub struct Sensor {
    source: SensorSource,
    fans: Vec<Fan>,
    curve: Curve,
    paths: Vec<PathBuf>,
    warned: bool,
    smoothed: Smoothed,
}

impl Sensor {
    pub fn new(sysfs: &Path, sensor: &FanSensor) -> Self {
        let paths = resolve_all(sysfs, &sensor.source);
        let warned = paths.is_empty();
        if warned {
            warn!("fan sensor {}: not found under sysfs", sensor.source);
        }
        Self {
            source: sensor.source.clone(),
            fans: sensor.fans.clone(),
            curve: sensor.curve,
            paths,
            warned,
            smoothed: Smoothed::default(),
        }
    }

    pub fn source(&self) -> &SensorSource {
        &self.source
    }

    pub fn fans(&self) -> &[Fan] {
        &self.fans
    }

    pub fn carry_smoothing(&mut self, prev: &Self) {
        self.smoothed = prev.smoothed;
    }

    pub fn rest(&mut self) {
        self.smoothed = Smoothed::default();
    }

    pub fn speed(&mut self, sysfs: &Path, dt: f32, smoothing: &Smoothing) -> Option<f32> {
        let temp = self.read_c(sysfs)?;
        let seen = self.smoothed.update(temp, dt, smoothing);
        Some(speed_at(&self.curve, seen))
    }

    pub fn peek_c(&self, sysfs: &Path) -> Option<f32> {
        if !self.paths.is_empty()
            && let Some(temp) = read_max_c(&self.paths)
        {
            return Some(temp);
        }
        let paths = resolve_all(sysfs, &self.source);
        read_max_c(&paths)
    }

    pub fn to_status(&self, sysfs: &Path) -> ryukaze_core::FanSensor {
        let (kind, name, label) = match &self.source {
            SensorSource::ThermalZone(tz) => ("thermal_zone".to_owned(), tz.clone(), String::new()),
            SensorSource::Hwmon { name, label } => (
                "hwmon".to_owned(),
                name.clone(),
                label.clone().unwrap_or_default(),
            ),
        };
        let temp_c = self.peek_c(sysfs).map(round_temp_c).unwrap_or(UNKNOWN_TEMP);
        ryukaze_core::FanSensor {
            kind,
            name,
            label,
            fans: self.fans.iter().map(ToString::to_string).collect(),
            temps: self.curve.temps.to_vec(),
            speeds: self.curve.speeds.to_vec(),
            temp_c,
        }
    }

    fn read_c(&mut self, sysfs: &Path) -> Option<f32> {
        if !self.paths.is_empty()
            && let Some(temp) = read_max_c(&self.paths)
        {
            return Some(temp);
        }
        self.paths = resolve_all(sysfs, &self.source);
        if !self.paths.is_empty()
            && let Some(temp) = read_max_c(&self.paths)
        {
            if self.warned {
                info!("fan sensor {}: available again", self.source);
                self.warned = false;
            }
            return Some(temp);
        }
        self.paths.clear();
        if !self.warned {
            warn!("fan sensor {}: unreadable", self.source);
            self.warned = true;
        }
        None
    }
}

fn round_temp_c(temp: f32) -> i16 {
    temp.round().clamp(-273.0, 1000.0) as i16
}

fn read_max_c(paths: &[PathBuf]) -> Option<f32> {
    let mut hottest: Option<f32> = None;
    for path in paths {
        let temp = read_millic(path)?;
        hottest = Some(hottest.map_or(temp, |cur| cur.max(temp)));
    }
    hottest
}

pub fn available(sysfs: &Path) -> Vec<AvailableSensor> {
    let mut found: BTreeMap<(u8, String, String), i16> = BTreeMap::new();
    let mut insert = |kind_order: u8, name: String, label: String, temp: f32| {
        let temp_c = round_temp_c(temp);
        found
            .entry((kind_order, name, label))
            .and_modify(|cur| *cur = (*cur).max(temp_c))
            .or_insert(temp_c);
    };

    for zone in sorted_dirs(&sysfs.join("class/thermal"), "thermal_zone") {
        let Ok(ty) = fs::read_to_string(zone.join("type")) else {
            continue;
        };
        let ty = ty.trim();
        if ty.is_empty() {
            continue;
        }
        if let Some(temp) = read_millic(&zone.join("temp")) {
            insert(0, ty.to_owned(), String::new(), temp);
        }
    }

    for hwmon in sorted_dirs(&sysfs.join("class/hwmon"), "hwmon") {
        let Ok(name) = fs::read_to_string(hwmon.join("name")) else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let Ok(entries) = fs::read_dir(&hwmon) else {
            continue;
        };
        let mut inputs: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("temp") && n.ends_with("_input"))
            })
            .collect();
        inputs.sort();
        for input in inputs {
            let Some(temp) = read_millic(&input) else {
                continue;
            };
            let Some(file) = input.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let label_path = hwmon.join(file.replace("_input", "_label"));
            let label = fs::read_to_string(label_path)
                .ok()
                .map(|text| text.trim().to_owned())
                .filter(|text| !text.is_empty());
            match label {
                Some(label) => insert(1, name.to_owned(), label, temp),
                None if file == "temp1_input" => insert(1, name.to_owned(), String::new(), temp),
                None => {}
            }
        }
    }

    found
        .into_iter()
        .map(|((kind_order, name, label), temp_c)| AvailableSensor {
            kind: if kind_order == 0 {
                "thermal_zone".into()
            } else {
                "hwmon".into()
            },
            name,
            label,
            temp_c,
        })
        .collect()
}

fn read_millic(path: &Path) -> Option<f32> {
    let raw = fs::read_to_string(path).ok()?;
    let milli: i32 = raw.trim().parse().ok()?;
    Some(milli as f32 / 1000.0)
}

fn sorted_dirs(dir: &Path, prefix: &str) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(prefix))
        })
        .collect();
    paths.sort();
    paths
}

fn resolve_all(sysfs: &Path, source: &SensorSource) -> Vec<PathBuf> {
    let mut found = Vec::new();
    match source {
        SensorSource::ThermalZone(want) => {
            for zone in sorted_dirs(&sysfs.join("class/thermal"), "thermal_zone") {
                if fs::read_to_string(zone.join("type")).is_ok_and(|ty| ty.trim() == want) {
                    let temp = zone.join("temp");
                    if temp.exists() {
                        found.push(temp);
                    }
                }
            }
        }
        SensorSource::Hwmon { name, label } => {
            for hwmon in sorted_dirs(&sysfs.join("class/hwmon"), "hwmon") {
                if !fs::read_to_string(hwmon.join("name")).is_ok_and(|found| found.trim() == name) {
                    continue;
                }
                match label {
                    None => {
                        let input = hwmon.join("temp1_input");
                        if input.exists() {
                            found.push(input);
                        }
                    }
                    Some(want) => {
                        let Ok(entries) = fs::read_dir(&hwmon) else {
                            continue;
                        };
                        let mut labels: Vec<PathBuf> = entries
                            .flatten()
                            .map(|entry| entry.path())
                            .filter(|path| {
                                path.file_name()
                                    .and_then(|n| n.to_str())
                                    .is_some_and(|n| n.starts_with("temp") && n.ends_with("_label"))
                            })
                            .collect();
                        labels.sort();
                        for lbl in labels {
                            if fs::read_to_string(&lbl).is_ok_and(|text| text.trim() == want)
                                && let Some(fname) = lbl.file_name().and_then(|n| n.to_str())
                            {
                                let input = hwmon.join(fname.replace("_label", "_input"));
                                if input.exists() {
                                    found.push(input);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn factory() -> Curve {
        Curve::new(&[50, 57, 64, 71, 78, 85], &[0, 40, 45, 50, 57, 65, 80]).unwrap()
    }

    #[test]
    fn reads_between_the_dots() {
        let curve = factory();
        assert_eq!(speed_at(&curve, 10.0), 0.0);
        assert_eq!(speed_at(&curve, 35.0), 20.0);
        assert_eq!(speed_at(&curve, 50.0), 40.0);
        assert!((speed_at(&curve, 60.5) - 47.5).abs() < 0.01);
        assert_eq!(speed_at(&curve, 85.0), 80.0);
        assert_eq!(speed_at(&curve, 99.0), 80.0);
    }

    #[test]
    fn a_spike_barely_moves_it() {
        let smoothing = Smoothing::default();
        let mut temp = Smoothed::default();
        temp.update(50.0, 0.0, &smoothing);
        assert!(temp.update(80.0, 2.0, &smoothing) < 56.0);
        // Back down: it falls slower than it rose.
        let after = temp.update(50.0, 2.0, &smoothing);
        assert!(after > 50.0 && after < 56.0, "{after}");
    }

    #[test]
    fn a_lasting_climb_comes_through() {
        let smoothing = Smoothing::default();
        let mut temp = Smoothed::default();
        temp.update(50.0, 0.0, &smoothing);
        let mut seen = 0.0;
        for _ in 0..30 {
            seen = temp.update(75.0, 2.0, &smoothing);
        }
        assert!(seen > 74.0, "{seen}");
    }

    #[test]
    fn panic_goes_straight_through() {
        let smoothing = Smoothing::default();
        let mut temp = Smoothed::default();
        temp.update(50.0, 0.0, &smoothing);
        assert_eq!(temp.update(95.0, 2.0, &smoothing), 95.0);
    }

    #[test]
    fn holds_are_valid_curves() {
        for fan in Fan::ALL {
            for speed in [0, 35, 100, 150] {
                let curve = hold(fan, speed);
                assert!(Curve::new(&curve.temps, &curve.speeds).is_ok(), "{curve:?}");
                assert_eq!(curve.speeds[6], 100);
            }
        }
    }

    #[test]
    fn extra_sensor_resolves_thermal_zone_and_hwmon() {
        let dir = tempfile::tempdir().unwrap();
        let tz = dir.path().join("class/thermal/thermal_zone3");
        fs::create_dir_all(&tz).unwrap();
        fs::write(tz.join("type"), "SEN3\n").unwrap();
        fs::write(tz.join("temp"), "48000\n").unwrap();

        let hw = dir.path().join("class/hwmon/hwmon7");
        fs::create_dir_all(&hw).unwrap();
        fs::write(hw.join("name"), "spd5118\n").unwrap();
        fs::write(hw.join("temp2_label"), "DIMM\n").unwrap();
        fs::write(hw.join("temp2_input"), "55000\n").unwrap();

        let curve = Curve::new(&[42, 45, 48, 51, 55, 60], &[0, 0, 30, 38, 46, 55, 70]).unwrap();
        let mut s_tz = Sensor::new(
            dir.path(),
            &FanSensor {
                source: SensorSource::ThermalZone("SEN3".into()),
                fans: Fan::ALL.to_vec(),
                curve,
            },
        );
        let smoothing = Smoothing::default();
        assert_eq!(s_tz.speed(dir.path(), 0.0, &smoothing), Some(38.0));

        fs::remove_dir_all(&tz).unwrap();
        let tz_moved = dir.path().join("class/thermal/thermal_zone9");
        fs::create_dir_all(&tz_moved).unwrap();
        fs::write(tz_moved.join("type"), "SEN3\n").unwrap();
        fs::write(tz_moved.join("temp"), "42000\n").unwrap();
        s_tz.rest();
        assert_eq!(s_tz.speed(dir.path(), 0.0, &smoothing), Some(0.0));

        let mut s_hw = Sensor::new(
            dir.path(),
            &FanSensor {
                source: SensorSource::Hwmon {
                    name: "spd5118".into(),
                    label: Some("DIMM".into()),
                },
                fans: vec![Fan::Cpu],
                curve,
            },
        );
        assert_eq!(s_hw.speed(dir.path(), 0.0, &smoothing), Some(55.0));

        let hw2 = dir.path().join("class/hwmon/hwmon8");
        fs::create_dir_all(&hw2).unwrap();
        fs::write(hw2.join("name"), "spd5118\n").unwrap();
        fs::write(hw2.join("temp1_input"), "51000\n").unwrap();
        fs::write(hw2.join("temp2_input"), "61000\n").unwrap();

        let hw3 = dir.path().join("class/hwmon/hwmon9");
        fs::create_dir_all(&hw3).unwrap();
        fs::write(hw3.join("name"), "spd5118\n").unwrap();
        fs::write(hw3.join("temp1_input"), "57000\n").unwrap();

        let mut s_multi = Sensor::new(
            dir.path(),
            &FanSensor {
                source: SensorSource::Hwmon {
                    name: "spd5118".into(),
                    label: None,
                },
                fans: Fan::ALL.to_vec(),
                curve,
            },
        );
        assert_eq!(s_multi.peek_c(dir.path()), Some(57.0));
        assert_eq!(s_multi.speed(dir.path(), 0.0, &smoothing), Some(61.0));

        let found = available(dir.path());
        assert_eq!(
            found,
            vec![
                AvailableSensor {
                    kind: "thermal_zone".into(),
                    name: "SEN3".into(),
                    label: String::new(),
                    temp_c: 42,
                },
                AvailableSensor {
                    kind: "hwmon".into(),
                    name: "spd5118".into(),
                    label: String::new(),
                    temp_c: 57,
                },
                AvailableSensor {
                    kind: "hwmon".into(),
                    name: "spd5118".into(),
                    label: "DIMM".into(),
                    temp_c: 55,
                },
            ]
        );
    }
}
