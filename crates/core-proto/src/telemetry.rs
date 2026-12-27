//! Telemetry and NTP-style clock sync messages for Channel 5 per PROTOCOL.md §8.

use serde::{Deserialize, Serialize};

pub const MSG_CLOCK_SYNC_PING: u16 = 0x0501;
pub const MSG_CLOCK_SYNC_PONG: u16 = 0x0502;
pub const MSG_DEVICE_HEALTH_REPORT: u16 = 0x0510;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClockSyncPing {
    pub seq: u32,
    pub t1_pc_send_us: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClockSyncPong {
    pub seq: u32,
    pub t1_pc_send_us: u64,
    pub t2_phone_recv_us: u64,
    pub t3_phone_send_us: u64,
}

/// Returns `(rtt_us, clock_offset_us)` where `clock_offset_us = phone_clock - pc_clock`.
pub fn compute_rtt_and_offset_us(
    t1_pc_send_us: u64,
    t2_phone_recv_us: u64,
    t3_phone_send_us: u64,
    t4_pc_recv_us: u64,
) -> (i64, i64) {
    let t1 = t1_pc_send_us as i128;
    let t2 = t2_phone_recv_us as i128;
    let t3 = t3_phone_send_us as i128;
    let t4 = t4_pc_recv_us as i128;

    let rtt = (t4 - t1) - (t3 - t2);
    let offset = ((t2 - t1) + (t3 - t4)) / 2;
    (rtt as i64, offset as i64)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceHealthReport {
    pub battery_percent: u8,
    pub charging_state: u8,
    pub battery_temp_decideg_c: i16,
    pub android_thermal_status: u8,
    pub cpu_usage_pct: u8,
    pub tx_video_fps_x10: u16,
    pub tx_bitrate_kbps: u32,
    pub encoder_dropped_frames: u32,
}
