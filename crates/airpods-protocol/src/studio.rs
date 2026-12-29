//! Native AirPods Studio protocol codecs: RTBuddy `devmotion6` protobuf parser,
//! AAC-ELD (`0x58`) access-unit extractor, quaternion head tracker, and OpenTrack / OSC output.

pub const AAP_MIC_HEADER: [u8; 8] = [0x04, 0x00, 0x04, 0x00, 0x58, 0x00, 0x01, 0x00];
pub const AAP_RTBUDDY_PREFIX: [u8; 10] = [0x04, 0x00, 0x04, 0x00, 0x17, 0x00, 0x00, 0x00, 0x10, 0x00];
pub const AAC_ELD_ASC: [u8; 4] = [0xF8, 0xE6, 0x30, 0x00];
pub const OPENTRACK_DEFAULT_ADDR: &str = "127.0.0.1:4242";
pub const OSC_DEFAULT_ADDR: &str = "127.0.0.1:8000";
pub const MAX2_MOTION_SERVICE: u8 = 6;
pub const MAX2_MOTION_POLL: [u8; 6] = [4, 0, 4, 0, 0x56, 0];

/// Nominal rate requested from each supported RTBuddy service.
pub const fn motion_rate_hz(id: u8) -> Option<u32> {
    match id {
        MAX2_MOTION_SERVICE => Some(50),
        14..=16 => Some(100),
        _ => None,
    }
}

/// Only a proxy that verified both the Max 2 PID and its catalog can enable service 6.
pub const fn motion_service_allowed(id: u8, max2_motion: bool) -> bool {
    motion_rate_hz(id).is_some() && (id != MAX2_MOTION_SERVICE || max2_motion)
}

const DEVMOTION6_MARKER: &[u8] = b"AccessoryService\x0a\x00\x00\x09devmotion6";
const MAX_STEP_DEG: f64 = 65.0;
const SWAP_CONFIRM_FRAMES: u32 = 5;

/// Decoded RTBuddy `0x17` motion record: either a `devmotion6` catalog announcement or a Q15 sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionRecord {
    CatalogService(u8),
    Sample { service: u8, xyz: [i16; 3] },
    /// Field 3 contains the service word and one bare input report.
    CompactSample {
        service: u8,
        xyz: [i16; 3],
    },
}

impl MotionRecord {
    pub fn preferred_catalog(records: &[Self], max2_motion: bool) -> Option<u8> {
        if max2_motion && records.contains(&Self::CatalogService(MAX2_MOTION_SERVICE)) {
            return Some(MAX2_MOTION_SERVICE);
        }
        records.iter().find_map(|r| r.catalog_service(max2_motion))
    }

    pub fn catalog_service(self, max2_motion: bool) -> Option<u8> {
        match self {
            Self::CatalogService(id) if motion_service_allowed(id, max2_motion) => Some(id),
            _ => None,
        }
    }
}

enum ProtoVal<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
}

fn parse_varint(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut val = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *buf.get(*pos)?;
        *pos += 1;
        if shift == 63 && byte > 1 {
            return None;
        }
        val |= ((byte & 0x7F) as u64) << shift;
        if byte < 0x80 {
            return Some(val);
        }
    }
    None
}

fn parse_proto_fields(buf: &[u8]) -> Option<Vec<(u64, ProtoVal<'_>)>> {
    let mut pos = 0usize;
    let mut out = Vec::new();
    while pos < buf.len() {
        let tag = parse_varint(buf, &mut pos)?;
        let field = tag >> 3;
        let wire = tag & 7;
        if field == 0 {
            return None;
        }
        match wire {
            0 => out.push((field, ProtoVal::Varint(parse_varint(buf, &mut pos)?))),
            1 => {
                let end = pos.checked_add(8)?;
                out.push((field, ProtoVal::Bytes(buf.get(pos..end)?)));
                pos = end;
            }
            2 => {
                let len = usize::try_from(parse_varint(buf, &mut pos)?).ok()?;
                let end = pos.checked_add(len)?;
                out.push((field, ProtoVal::Bytes(buf.get(pos..end)?)));
                pos = end;
            }
            5 => {
                let end = pos.checked_add(4)?;
                out.push((field, ProtoVal::Bytes(buf.get(pos..end)?)));
                pos = end;
            }
            _ => return None,
        }
    }
    Some(out)
}

// Only samples that can advance tracker calibration count as stream activity.
fn q15_vector(xyz: [i16; 3]) -> Option<([f64; 3], f64)> {
    let v = xyz.map(|n| f64::from(n) / 32768.0);
    let norm = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    (0.01 < norm && norm < 1.01).then_some((v, norm))
}

fn attitude(report: &[u8]) -> Option<[i16; 3]> {
    if report.len() != 58 || report[0] != 1 {
        return None;
    }
    let xyz = [
        i16::from_le_bytes([report[20], report[21]]),
        i16::from_le_bytes([report[22], report[23]]),
        i16::from_le_bytes([report[24], report[25]]),
    ];
    q15_vector(xyz)?;
    Some(xyz)
}

/// Parses devmotion6 catalog IDs (field 5) and normal (7) or compact (3) Q15 reports.
pub fn parse_rtbuddy_motion_records(packet: &[u8]) -> Vec<MotionRecord> {
    if packet.len() < 12 || !packet.starts_with(&AAP_RTBUDDY_PREFIX) {
        return Vec::new();
    }
    let body_len = u16::from_le_bytes([packet[10], packet[11]]) as usize;
    if packet.len() != 12 + body_len {
        return Vec::new();
    }
    let Some(top_fields) = parse_proto_fields(&packet[12..]) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (kind, val) in top_fields {
        let ProtoVal::Bytes(body) = val else {
            continue;
        };
        if kind == 3 {
            if let [MAX2_MOTION_SERVICE, 0, report @ ..] = body
                && let Some(xyz) = attitude(report)
            {
                out.push(MotionRecord::CompactSample {
                    service: MAX2_MOTION_SERVICE,
                    xyz,
                });
            }
            continue;
        }
        if kind != 5 && kind != 7 {
            continue;
        }
        let Some(rec) = parse_proto_fields(body) else {
            continue;
        };
        let mut service: Option<u8> = None;
        let mut meta: Option<&[u8]> = None;
        let mut payload: Option<&[u8]> = None;
        for (f, v) in rec {
            match (f, v) {
                (1, ProtoVal::Varint(n)) => {
                    service = u8::try_from(n).ok().filter(|&id| motion_rate_hz(id).is_some());
                }
                (2, ProtoVal::Bytes(b)) => meta = Some(b),
                (3, ProtoVal::Bytes(b)) => payload = Some(b),
                _ => {}
            }
        }
        let Some(svc) = service else {
            continue;
        };
        if kind == 5
            && let Some(m) = meta
            && m.windows(DEVMOTION6_MARKER.len()).any(|w| w == DEVMOTION6_MARKER)
        {
            out.push(MotionRecord::CatalogService(svc));
        }
        if kind == 7
            && let Some(xyz) = payload.and_then(attitude)
        {
            out.push(MotionRecord::Sample { service: svc, xyz });
        }
    }
    out
}

/// Extracts raw AAC-ELD access units from an AAP `0x58` microphone packet (`04 00 04 00 58 00 01 00 ...`).
pub fn parse_aac_eld_access_units(frame: &[u8]) -> Result<Vec<&[u8]>, &'static str> {
    if !frame.starts_with(&AAP_MIC_HEADER) {
        return Ok(Vec::new());
    }
    if frame.len() < 22 {
        return Err("truncated 0x58 header");
    }
    let mut offset = 22usize;
    let mut units = Vec::new();
    while offset < frame.len() {
        if frame.len() - offset < 5 {
            return Err("partial audio header");
        }
        let len = frame[offset + 4] as usize;
        offset += 5;
        if len == 0 || offset + len > frame.len() {
            return Err("invalid audio length");
        }
        units.push(&frame[offset..offset + len]);
        offset += len;
    }
    Ok(units)
}

#[derive(Debug, Clone, Copy)]
struct Quat {
    x: f64,
    y: f64,
    z: f64,
    w: f64,
}

impl Quat {
    fn from_z_rotation(angle_rad: f64) -> Self {
        let half = 0.5 * angle_rad;
        Self {
            x: 0.0,
            y: 0.0,
            z: half.sin(),
            w: half.cos(),
        }
    }

    fn inv(self) -> Self {
        Self {
            x: -self.x,
            y: -self.y,
            z: -self.z,
            w: self.w,
        }
    }

    fn normalized(self) -> Self {
        let n = (self.x * self.x + self.y * self.y + self.z * self.z + self.w * self.w).sqrt();
        if n < 1e-12 {
            Self {
                x: 0.0,
                y: 0.0,
                z: 0.0,
                w: 1.0,
            }
        } else {
            Self {
                x: self.x / n,
                y: self.y / n,
                z: self.z / n,
                w: self.w / n,
            }
        }
    }

    fn mul(self, rhs: Self) -> Self {
        Self {
            x: self.w * rhs.x + self.x * rhs.w + self.y * rhs.z - self.z * rhs.y,
            y: self.w * rhs.y - self.x * rhs.z + self.y * rhs.w + self.z * rhs.x,
            z: self.w * rhs.z + self.x * rhs.y - self.y * rhs.x + self.z * rhs.w,
            w: self.w * rhs.w - self.x * rhs.x - self.y * rhs.y - self.z * rhs.z,
        }
    }

    fn rotate_vec(self, v: [f64; 3]) -> [f64; 3] {
        let p = Self {
            x: v[0],
            y: v[1],
            z: v[2],
            w: 0.0,
        };
        let r = self.mul(p).mul(self.inv());
        [r.x, r.y, r.z]
    }

    fn mean(quats: &[Self]) -> Self {
        let Some(&ref_q) = quats.first() else {
            return Self {
                x: 0.0,
                y: 0.0,
                z: 0.0,
                w: 1.0,
            };
        };
        let mut sum = Self {
            x: 0.0,
            y: 0.0,
            z: 0.0,
            w: 0.0,
        };
        for &q in quats {
            let dot = q.x * ref_q.x + q.y * ref_q.y + q.z * ref_q.z + q.w * ref_q.w;
            let sign = if dot < 0.0 { -1.0 } else { 1.0 };
            sum.x += sign * q.x;
            sum.y += sign * q.y;
            sum.z += sign * q.z;
            sum.w += sign * q.w;
        }
        sum.normalized()
    }

    /// Intrinsic ZYX Euler angles `[z, y, x]` in degrees (matches `scipy.spatial.transform.Rotation.as_euler("ZYX", degrees=True)`).
    fn as_euler_zyx_deg(self) -> [f64; 3] {
        let q = self.normalized();
        let (x, y, z, w) = (q.x, q.y, q.z, q.w);
        let r00 = 1.0 - 2.0 * (y * y + z * z);
        let r10 = 2.0 * (x * y + w * z);
        let r20 = 2.0 * (x * z - w * y);
        let r21 = 2.0 * (y * z + w * x);
        let r22 = 1.0 - 2.0 * (x * x + y * y);

        let y_rad = (-r20).clamp(-1.0, 1.0).asin();
        let z_rad = r10.atan2(r00);
        let x_rad = r21.atan2(r22);
        [z_rad.to_degrees(), y_rad.to_degrees(), x_rad.to_degrees()]
    }

    /// In right/forward/up coordinates the Dolby receiver reconstructs the
    /// physical pose as Ry(roll) Rx(pitch) Rz(yaw). At a pole, fold roll into yaw.
    fn dolby_ypr(self) -> [f32; 3] {
        let Self { x, y, z, w } = self.normalized();
        let sin_pitch = (2.0 * (w * x - y * z)).clamp(-1.0, 1.0);
        let (yaw, roll) = if sin_pitch.abs() >= 1.0 - 1e-12 {
            (
                (2.0 * (w * z - x * y)).atan2(1.0 - 2.0 * (y * y + z * z)),
                0.0,
            )
        } else {
            (
                (2.0 * (x * y + w * z)).atan2(1.0 - 2.0 * (x * x + z * z)),
                (2.0 * (x * z + w * y)).atan2(1.0 - 2.0 * (x * x + y * y)),
            )
        };
        [yaw, sin_pitch.asin(), roll].map(|v| v.to_degrees() as f32)
    }
}

fn wrap_deg(a: f64) -> f64 {
    (a + 180.0).rem_euclid(360.0) - 180.0
}

#[derive(Debug, Clone, Copy)]
pub struct HeadPose {
    /// Smoothed OpenTrack angles also used by the Studio UI and Spatial.
    pub angles_deg: [f64; 3],
    /// Fresh calibrated sample for an OSC receiver with its own smoothing.
    pub osc_ypr: Option<[f32; 3]>,
}

/// Device-relative Q15 quaternion head-pose tracker producing neutral-centered OpenTrack `[yaw, pitch, roll]` degrees.
#[derive(Debug, Clone)]
pub struct HeadTracker {
    // The proxy binds a Studio pipe to one verified pair until it closes.
    product_id: Option<u16>,
    primary_is_left: Option<bool>,
    home: Option<Quat>,
    basis: Quat,
    calibration: Vec<Quat>,
    angles: [f64; 3],
    count: u32,
    spike_streak: u32,
}

impl Default for HeadTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl HeadTracker {
    pub fn new() -> Self {
        Self::for_product_id(None)
    }

    pub fn for_product_id(product_id: Option<u16>) -> Self {
        Self {
            product_id,
            primary_is_left: None,
            home: None,
            basis: Quat::from_z_rotation(0.0),
            calibration: Vec::with_capacity(20),
            angles: [0.0; 3],
            count: 0,
            spike_streak: 0,
        }
    }

    pub fn reset(&mut self) {
        *self = Self {
            primary_is_left: self.primary_is_left,
            ..Self::for_product_id(self.product_id)
        };
    }

    pub fn osc_uses_primary_pod(&self) -> bool {
        self.product_id == Some(crate::AirPodsModel::AirPodsPro3.product_id())
    }

    /// Returns true on the first report or a role change. Keep the shared
    /// yaw reference and OpenTrack filter even if the report arrives late.
    pub fn set_primary_pod(&mut self, primary_is_left: bool) -> bool {
        let changed = self.primary_is_left.replace(primary_is_left) != Some(primary_is_left);
        if changed && self.osc_uses_primary_pod() && self.home.is_none() {
            // A partial calibration can span two different sensor mountings.
            // Keep the warm-up count, but collect a full window on this side.
            self.calibration.clear();
        }
        changed
    }

    fn set_home(&mut self, home: Quat) {
        let lateral = home.rotate_vec([0.0, 0.0, 1.0]);
        self.basis = Quat::from_z_rotation((-lateral[0]).atan2(lateral[1]));
        self.home = Some(home);
        // The spike filter must compare the next pose against the new origin.
        self.angles = [0.0; 3];
        self.spike_streak = 0;
    }

    /// Feeds one Q15 XYZ sample. Returns `Some([yaw, pitch, roll])` in degrees once calibrated.
    pub fn update(&mut self, xyz: [i16; 3]) -> Option<[f64; 3]> {
        self.update_pose(xyz, None).map(|pose| pose.angles_deg)
    }

    /// Update calibration once for both outputs. Pass the active RTBuddy
    /// service when OSC is enabled to select the physical sensor mounting.
    pub fn update_pose(&mut self, xyz: [i16; 3], osc_service: Option<u8>) -> Option<HeadPose> {
        let ([vx, vy, vz], norm) = q15_vector(xyz)?;
        let orientation = Quat {
            x: vx,
            y: vy,
            z: vz,
            w: (1.0 - norm).max(0.0).sqrt(),
        }
        .normalized();

        self.count += 1;
        if self.count <= 12 {
            return None;
        }
        if self.home.is_none() {
            self.calibration.push(orientation);
            if self.calibration.len() < 20 {
                return None;
            }
            self.set_home(Quat::mean(&self.calibration));
        }

        let home = self.home?;
        let delta = self
            .basis
            .inv()
            .mul(orientation)
            .mul(home.inv())
            .mul(self.basis);
        let e = delta.as_euler_zyx_deg();
        let values = [-e[0], -e[1], e[2]];
        let diff = [
            wrap_deg(values[0] - self.angles[0]),
            wrap_deg(values[1] - self.angles[1]),
            wrap_deg(values[2] - self.angles[2]),
        ];
        let max_step = diff[0].abs().max(diff[1].abs()).max(diff[2].abs());
        if max_step > MAX_STEP_DEG {
            self.spike_streak += 1;
            if self.spike_streak >= SWAP_CONFIRM_FRAMES {
                self.set_home(orientation);
            }
            return Some(HeadPose {
                angles_deg: self.angles,
                osc_ypr: None,
            });
        }

        self.spike_streak = 0;
        for (angle, delta) in self.angles.iter_mut().zip(diff) {
            *angle = wrap_deg(*angle + 0.45 * delta);
        }
        let osc_ypr = match osc_service {
            Some(MAX2_MOTION_SERVICE) => {
                // The Max sensor is fixed to the headband. Express the local
                // rotation in listener axes (-Z, X, -Y).
                let q = home.inv().mul(orientation);
                Some(Quat {
                    x: -q.z,
                    y: q.x,
                    z: -q.y,
                    w: q.w,
                })
            }
            Some(14..=16) => {
                // Pro 3's lateral reference follows the primary pod. The two
                // mountings differ by a half turn around up. Keep the previous
                // Pro 3 mapping until the first role report on this link.
                let (x, y) = if self.osc_uses_primary_pod() && self.primary_is_left.unwrap_or(true) {
                    (-delta.y, delta.x)
                } else {
                    (delta.y, -delta.x)
                };
                Some(Quat {
                    x,
                    y,
                    z: delta.z,
                    w: delta.w,
                })
            }
            _ => None,
        }
        .map(Quat::dolby_ypr);
        Some(HeadPose {
            angles_deg: self.angles,
            osc_ypr,
        })
    }
}

/// Encodes `[yaw, pitch, roll]` degrees into a 48-byte OpenTrack UDP payload (`<6d`: X, Y, Z, Yaw, Pitch, Roll).
pub fn encode_opentrack_udp(angles: [f64; 3]) -> [u8; 48] {
    let mut out = [0u8; 48];
    let vals = [0.0f64, 0.0, 0.0, angles[0], angles[1], angles[2]];
    for (i, v) in vals.iter().enumerate() {
        out[i * 8..(i + 1) * 8].copy_from_slice(&v.to_le_bytes());
    }
    out
}

/// One OSC message per datagram: two padded strings and three big-endian
/// float32 angles in degrees (yaw, pitch, roll).
pub fn encode_osc_ypr(angles: [f32; 3]) -> [u8; 28] {
    let mut out = [0; 28];
    out[..16].copy_from_slice(b"/ypr\0\0\0\0,fff\0\0\0\0");
    out[16..].copy_from_slice(angles.map(f32::to_be_bytes).as_flattened());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_varint(mut v: u64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let b = (v & 0x7F) as u8;
            v >>= 7;
            if v != 0 {
                out.push(b | 0x80);
            } else {
                out.push(b);
                break;
            }
        }
        out
    }

    fn pb_field_bytes(field: u64, data: &[u8]) -> Vec<u8> {
        let mut out = encode_varint((field << 3) | 2);
        out.extend_from_slice(&encode_varint(data.len() as u64));
        out.extend_from_slice(data);
        out
    }

    fn pb_field_varint(field: u64, val: u64) -> Vec<u8> {
        let mut out = encode_varint(field << 3);
        out.extend_from_slice(&encode_varint(val));
        out
    }

    #[test]
    fn motion_rates_do_not_authorize_unknown_or_unverified_services() {
        assert_eq!(motion_rate_hz(6), Some(50));
        assert!(!motion_service_allowed(6, false));
        assert!(motion_service_allowed(6, true));
        for id in 14..=16 {
            assert_eq!(motion_rate_hz(id), Some(100));
            assert!(motion_service_allowed(id, false));
        }
        for id in [0, 7, 13, 17, 255] {
            assert_eq!(motion_rate_hz(id), None);
            assert!(!motion_service_allowed(id, true));
        }
    }

    #[test]
    fn discovery_skips_unapproved_max2_service_in_a_mixed_catalog() {
        let mut body = Vec::new();
        for id in [6, 15] {
            let mut catalog = pb_field_varint(1, id);
            catalog.extend(pb_field_bytes(2, DEVMOTION6_MARKER));
            body.extend(pb_field_bytes(5, &catalog));
        }
        let mut packet = AAP_RTBUDDY_PREFIX.to_vec();
        packet.extend((body.len() as u16).to_le_bytes());
        packet.extend(body);
        let select = |approved| {
            parse_rtbuddy_motion_records(&packet)
                .into_iter()
                .find_map(|rec| rec.catalog_service(approved))
        };
        assert_eq!(select(false), Some(15));
        assert_eq!(select(true), Some(6));
    }

    #[test]
    fn parses_max2_catalog_and_both_motion_formats() {
        let mut catalog = pb_field_varint(1, 6);
        catalog.extend(pb_field_bytes(2, DEVMOTION6_MARKER));
        let mut report = [0u8; 58];
        report[0] = 1;
        report[20..26].copy_from_slice(&[0, 4, 0, 0xf8, 0, 0x20]);
        let mut regular = pb_field_varint(1, 6);
        regular.extend(pb_field_bytes(3, &report));
        let mut body = pb_field_bytes(5, &catalog);
        body.extend(pb_field_bytes(7, &regular));
        let compact = [&[6, 0][..], &report].concat();
        body.extend(pb_field_bytes(3, &compact));
        body.extend(pb_field_bytes(3, &compact));
        let mut packet = AAP_RTBUDDY_PREFIX.to_vec();
        packet.extend((body.len() as u16).to_le_bytes());
        packet.extend(body);
        let xyz = [1024, -2048, 8192];
        assert_eq!(
            parse_rtbuddy_motion_records(&packet),
            [
                MotionRecord::CatalogService(6),
                MotionRecord::Sample { service: 6, xyz },
                MotionRecord::CompactSample { service: 6, xyz },
                MotionRecord::CompactSample { service: 6, xyz },
            ]
        );
        for len in 0..packet.len() {
            assert!(parse_rtbuddy_motion_records(&packet[..len]).is_empty());
        }
    }

    #[test]
    fn invalid_q15_vectors_cannot_keep_motion_alive() {
        for xyz in [[42i16, 0, 0], [0, 0, 0], [32767, 32767, 0]] {
            let mut report = [0u8; 58];
            report[0] = 1;
            report[20..26].copy_from_slice(xyz.map(i16::to_le_bytes).as_flattened());
            report[26] = 1;
            let mut regular = pb_field_varint(1, 6);
            regular.extend(pb_field_bytes(3, &report));
            let mut body = pb_field_bytes(7, &regular);
            body.extend(pb_field_bytes(3, &[&[6, 0][..], &report].concat()));
            let mut packet = AAP_RTBUDDY_PREFIX.to_vec();
            packet.extend((body.len() as u16).to_le_bytes());
            packet.extend(body);
            assert!(parse_rtbuddy_motion_records(&packet).is_empty());
        }
    }

    #[test]
    fn rejects_unrelated_and_malformed_compact_reports() {
        for (id, format, len, data) in [
            (7u16, 1, 60, 42),
            (0x106, 1, 60, 42),
            (6, 2, 60, 42),
            (6, 1, 59, 42),
            (6, 1, 61, 42),
            (6, 1, 60, 0),
        ] {
            let mut report = vec![0; len];
            report[..2].copy_from_slice(&id.to_le_bytes());
            report[2] = format;
            report[23] = data;
            let body = pb_field_bytes(3, &report);
            let mut packet = AAP_RTBUDDY_PREFIX.to_vec();
            packet.extend((body.len() as u16).to_le_bytes());
            packet.extend(body);
            assert!(parse_rtbuddy_motion_records(&packet).is_empty());
        }
    }

    #[test]
    fn parses_rtbuddy_devmotion6_catalog_and_sample() {
        let mut f5 = pb_field_varint(1, 15);
        f5.extend_from_slice(&pb_field_bytes(2, DEVMOTION6_MARKER));

        let mut payload = [0u8; 58];
        payload[0] = 1;
        payload[20..22].copy_from_slice(&1234i16.to_le_bytes());
        payload[22..24].copy_from_slice(&(-567i16).to_le_bytes());
        payload[24..26].copy_from_slice(&8900i16.to_le_bytes());
        let mut f7 = pb_field_varint(1, 15);
        f7.extend_from_slice(&pb_field_bytes(3, &payload));

        let mut body = pb_field_bytes(5, &f5);
        body.extend_from_slice(&pb_field_bytes(7, &f7));
        let mut pkt = AAP_RTBUDDY_PREFIX.to_vec();
        pkt.extend_from_slice(&(body.len() as u16).to_le_bytes());
        pkt.extend_from_slice(&body);

        let recs = parse_rtbuddy_motion_records(&pkt);
        assert_eq!(
            recs,
            vec![
                MotionRecord::CatalogService(15),
                MotionRecord::Sample {
                    service: 15,
                    xyz: [1234, -567, 8900],
                },
            ]
        );
    }

    #[test]
    fn parses_aac_eld_access_units_and_rejects_corrupt() {
        let mut frame = AAP_MIC_HEADER.to_vec();
        frame.resize(22, 0);
        frame.extend_from_slice(&[0, 0, 0, 0, 3, 0xAA, 0xBB, 0xCC]);
        frame.extend_from_slice(&[0, 0, 0, 0, 2, 0x11, 0x22]);
        let units = parse_aac_eld_access_units(&frame).unwrap();
        assert_eq!(units, vec![&[0xAA, 0xBB, 0xCC][..], &[0x11, 0x22][..]]);

        frame.push(0x99); // trailing partial header
        assert!(parse_aac_eld_access_units(&frame).is_err());
    }

    #[test]
    fn osc_message_matches_the_dolby_compound_pose_fixture() {
        let wire = encode_osc_ypr([10.5, -3.25, 1.0]);
        assert_eq!(&wire[..16], b"/ypr\0\0\0\0,fff\0\0\0\0");
        assert_eq!(
            &wire[16..],
            &[0x41, 0x28, 0, 0, 0xc0, 0x50, 0, 0, 0x3f, 0x80, 0, 0]
        );
        // MacinDecode's OSC receiver fixture: physical ZXY (35°, 25°, -10°).
        let q = Quat::from_z_rotation(35_f64.to_radians())
            .mul(tilt(25.0, 0.0))
            .mul(tilt(0.0, -10.0));
        let expected = [0x4208_d82b, 0x41d1_19fb, 0x40c5_6aef].map(f32::from_bits);
        for (angle, reference) in q.dolby_ypr().into_iter().zip(expected) {
            assert!((angle - reference).abs() < 0.001);
        }
    }

    fn tilt(pitch: f64, roll: f64) -> Quat {
        let (sp, cp) = (pitch.to_radians() / 2.0).sin_cos();
        let (sr, cr) = (roll.to_radians() / 2.0).sin_cos();
        Quat {
            x: sp * cr,
            y: sr * cp,
            z: -sp * sr,
            w: cp * cr,
        }
    }

    fn q15(q: Quat) -> [i16; 3] {
        let scale = if q.w < 0.0 { -32768.0 } else { 32768.0 };
        [q.x, q.y, q.z].map(|n| (n * scale).round() as i16)
    }

    #[test]
    fn dolby_ypr_preserves_rotation_at_both_pitch_poles() {
        for pitch in [-90.0, 90.0] {
            let q = tilt(pitch, -23.0).mul(Quat::from_z_rotation(37_f64.to_radians()));
            let [y, p, r] = q.dolby_ypr().map(f64::from);
            assert_eq!(r, 0.0);
            let recovered = tilt(p, r).mul(Quat::from_z_rotation(y.to_radians()));
            assert!((q.inv().mul(recovered).w.abs() - 1.0).abs() < 1e-10);
        }
    }

    #[test]
    fn osc_uses_the_calibrated_mount_and_does_not_change_opentrack() {
        let pose = tilt(12.0, -8.0).mul(Quat::from_z_rotation(23_f64.to_radians()));
        for service in [6, 14, 15, 16] {
            let mut t = HeadTracker::new();
            let home = Quat::from_z_rotation(32_f64.to_radians()).mul(tilt(0.0, 75.0));
            for _ in 0..31 {
                assert!(t.update_pose(q15(home), Some(service)).is_none());
            }
            let center = t.update_pose(q15(home), Some(service)).unwrap();
            assert!(center.osc_ypr.unwrap().iter().all(|a| a.abs() < 0.01));
            let moved = if service == 6 {
                home.mul(Quat {
                    x: pose.y,
                    y: -pose.z,
                    z: -pose.x,
                    w: pose.w,
                })
            } else {
                let lateral = Quat::from_z_rotation(32_f64.to_radians());
                lateral.mul(pose).mul(lateral.inv()).mul(home)
            };
            let mut legacy = t.clone();
            let both = t.update_pose(q15(moved), Some(service)).unwrap();
            assert_eq!(legacy.update(q15(moved)).unwrap(), both.angles_deg);
            for (value, expected) in both.osc_ypr.unwrap().into_iter().zip([23.0, 12.0, -8.0]) {
                assert!(
                    (value - expected).abs() < 0.02,
                    "service {service}: {value}"
                );
            }
            assert!(t.update_pose([0; 3], Some(service)).is_none());
            t.reset();
            assert!(t.update_pose(q15(moved), Some(service)).is_none());
        }
    }

    #[test]
    fn pro3_osc_maps_up_and_right_tilt_without_reversing_yaw_or_opentrack() {
        for left in [true, false] {
            check_pro3_mount(left);
        }
    }

    fn check_pro3_mount(left: bool) {
        // Define listener motion independently of the calibration basis.
        let home = tilt(0.0, if left { -75.0 } else { 75.0 });
        let mut pro3 = HeadTracker::for_product_id(Some(0x2027));
        assert!(pro3.set_primary_pod(left));
        for service in 14..=16 {
            for [yaw, pitch, roll] in [
                [0.0_f64, 25.0, 0.0],
                [0.0, -25.0, 0.0],
                [0.0, 0.0, 20.0],
                [0.0, 0.0, -20.0],
                [35.0, 0.0, 0.0],
                [-30.0, 15.0, -12.0],
            ] {
                pro3.reset();
                let mut other = HeadTracker::for_product_id(Some(0x2024));
                other.set_primary_pod(left);
                for _ in 0..32 {
                    pro3.update_pose(q15(home), None);
                    other.update_pose(q15(home), None);
                }
                let motion = tilt(pitch, roll).mul(Quat::from_z_rotation(yaw.to_radians()));
                let xyz = q15(motion.mul(home));
                let corrected = pro3.update_pose(xyz, Some(service)).unwrap();
                let legacy = other.update_pose(xyz, Some(service)).unwrap();
                assert_eq!(corrected.angles_deg, legacy.angles_deg);
                let new = corrected.osc_ypr.unwrap();
                let old = legacy.osc_ypr.unwrap();
                assert_eq!(new, if left { [old[0], -old[1], -old[2]] } else { old });
                let packet = encode_osc_ypr(new);
                for (&bytes, expected) in packet[16..].as_chunks::<4>().0.iter().zip([yaw, pitch, roll]) {
                    let degrees = f32::from_be_bytes(bytes);
                    assert!((f64::from(degrees) - expected).abs() < 0.02);
                }
            }
        }
    }

    #[test]
    fn pro3_calibration_never_averages_samples_from_opposite_ears() {
        for first_left in [true, false] {
            let mut tracker = HeadTracker::for_product_id(Some(0x2027));
            let neutral = |left| q15(tilt(0.0, if left { -75.0 } else { 75.0 }));
            tracker.set_primary_pod(first_left);
            for _ in 0..17 {
                assert!(tracker.update_pose(neutral(first_left), None).is_none());
            }
            let left = !first_left;
            assert!(tracker.set_primary_pod(left));
            for _ in 0..19 {
                assert!(!tracker.set_primary_pod(left));
                assert!(tracker.update_pose(neutral(left), Some(16)).is_none());
            }
            let center = tracker.update_pose(neutral(left), Some(16)).unwrap();
            assert!(center.osc_ypr.unwrap().iter().all(|a| a.abs() < 0.01));
            assert!(center.angles_deg.iter().all(|a| a.abs() < 0.01));
        }
    }

    #[test]
    fn pro3_osc_follows_late_and_changing_primary_reports_without_resetting_yaw() {
        let mut tracker = HeadTracker::for_product_id(Some(0x2027));
        let home = tilt(0.0, 75.0);
        for _ in 0..32 {
            tracker.update(q15(home));
        }
        let motion = tilt(15.0, -10.0).mul(Quat::from_z_rotation(25_f64.to_radians()));
        let xyz = q15(motion.mul(home));
        let mut baseline = tracker.clone();
        let first = tracker.update_pose(xyz, Some(16)).unwrap().osc_ypr.unwrap();
        baseline.update(xyz);
        for left in [false, true, false] {
            assert!(tracker.set_primary_pod(left));
            assert!(!tracker.set_primary_pod(left));
            let pose = tracker.update_pose(xyz, Some(16)).unwrap();
            assert_eq!(pose.angles_deg, baseline.update(xyz).unwrap());
            let sign = if left { 1.0 } else { -1.0 };
            assert_eq!(pose.osc_ypr, Some([first[0], sign * first[1], sign * first[2]]));
        }
    }

    #[test]
    fn pro3_osc_recovers_the_same_pose_after_the_primary_mount_swaps() {
        let mut tracker = HeadTracker::for_product_id(Some(0x2027));
        let motion = tilt(15.0, -10.0).mul(Quat::from_z_rotation(25_f64.to_radians()));
        for left in [true, false, true] {
            tracker.set_primary_pod(left);
            let home = tilt(0.0, if left { -75.0 } else { 75.0 });
            for _ in 0..32 {
                tracker.update_pose(q15(home), Some(16));
            }
            let moved = tracker.update_pose(q15(motion.mul(home)), Some(16)).unwrap();
            for (value, expected) in moved.osc_ypr.unwrap().into_iter().zip([25.0, 15.0, -10.0]) {
                assert!((value - expected).abs() < 0.02);
            }
        }
    }

    #[test]
    fn osc_skips_spikes_and_unknown_mounts() {
        let mut t = HeadTracker::new();
        let neutral = [0, 0, 8000];
        for _ in 0..32 {
            t.update(neutral);
        }
        assert!(t.update_pose(neutral, Some(99)).unwrap().osc_ypr.is_none());
        assert!(
            t.update_pose([0, 0, -28000], Some(16))
                .unwrap()
                .osc_ypr
                .is_none()
        );
        assert!(t.update_pose(neutral, Some(16)).unwrap().osc_ypr.is_some());
    }

    #[test]
    fn osc_resumes_after_a_bud_swap_while_looking_sideways() {
        let mut tracker = HeadTracker::new();
        let sample = |yaw: f64| {
            q15(Quat::from_z_rotation(yaw.to_radians()).mul(tilt(0.0, 75.0)))
        };
        for _ in 0..32 {
            tracker.update_pose(sample(0.0), Some(16));
        }
        for yaw in 1..=80 {
            let pose = tracker.update_pose(sample(f64::from(yaw)), Some(16)).unwrap();
            assert!(pose.osc_ypr.is_some());
        }
        assert!(tracker.angles[0].abs() > MAX_STEP_DEG);

        let swapped = sample(-100.0);
        for _ in 0..SWAP_CONFIRM_FRAMES {
            assert!(tracker.update_pose(swapped, Some(16)).unwrap().osc_ypr.is_none());
        }
        for _ in 0..200 {
            let pose = tracker.update_pose(swapped, Some(16)).unwrap();
            assert!(pose.angles_deg.iter().all(|a| a.abs() < 0.01));
            assert!(pose.osc_ypr.unwrap().iter().all(|a| a.abs() < 0.01));
        }
    }

    #[test]
    fn tracker_calibrates_rejects_spikes_rehomes_on_swap_and_packs_opentrack() {
        let mut t = HeadTracker::new();
        assert_eq!(t.update([0, 0, 0]), None);
        assert_eq!(t.update([32767, 32767, 0]), None);

        let neutral = [0, 0, 8000];
        for _ in 0..31 {
            assert_eq!(t.update(neutral), None);
        }
        let ang = t.update(neutral).expect("calibrated on 32nd frame");
        assert!(ang.iter().all(|a| a.abs() < 1.0));

        // Single-frame 180-deg jump is rejected
        let swapped = [0, 0, -28000];
        let after_spike = t.update(swapped).unwrap();
        assert!(after_spike.iter().all(|a| a.abs() < 1.0));

        // Persistent bud swap (>= 5 frames) re-homes smoothly
        let mut after_swap = after_spike;
        for _ in 0..6 {
            after_swap = t.update(swapped).unwrap();
        }
        assert!(after_swap.iter().all(|a| a.abs() < 5.0));

        let udp = encode_opentrack_udp([10.5, -3.25, 1.0]);
        assert_eq!(udp.len(), 48);
        assert_eq!(f64::from_le_bytes(udp[24..32].try_into().unwrap()), 10.5);
        assert_eq!(f64::from_le_bytes(udp[32..40].try_into().unwrap()), -3.25);
        assert_eq!(f64::from_le_bytes(udp[40..48].try_into().unwrap()), 1.0);
    }
}

#[cfg(test)]
#[test]
fn motion_varint_rejects_overflow() {
    let mut bytes = [0xff; 10];
    bytes[9] = 1;
    assert_eq!(parse_varint(&bytes, &mut 0), Some(u64::MAX));
    bytes[9] = 2;
    assert_eq!(parse_varint(&bytes, &mut 0), None);
}

#[cfg(test)]
#[test]
fn tracker_rehomes_after_large_turn() {
    let mut tracker = HeadTracker::new();
    for z in [8000, 19000, 28000] {
        for _ in 0..40 {
            tracker.update([0, 0, z]);
        }
    }
    assert!(tracker.angles[0].abs() > MAX_STEP_DEG);
    for _ in 0..10 {
        tracker.update([0, 0, -28000]);
    }
    assert!(tracker.angles[0].abs() < 1.0);
}

#[cfg(test)]
#[test]
fn verified_max2_prefers_its_catalog_entry() {
    use MotionRecord::CatalogService;
    let records = [CatalogService(14), CatalogService(6)];
    assert_eq!(MotionRecord::preferred_catalog(&records, true), Some(6));
    assert_eq!(MotionRecord::preferred_catalog(&records, false), Some(14));
    assert_eq!(MotionRecord::preferred_catalog(&records[1..], false), None);
}
