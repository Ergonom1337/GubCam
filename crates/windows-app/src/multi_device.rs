//! Multi-device slot registry for managing real connected phones and an optional simulated 2nd slot.

use core_proto::DeviceHealthReport;

const DEMO_DEVICE_NAME: &str = "Pixel Demo (Sim)";
const DEMO_DEVICE_TRANSPORT: &str = "Loopback Sim";

/// Registered Android device slot displayed in the Devices tab and selector chips.
#[derive(Debug, Clone)]
pub struct DeviceSlot {
    pub id: u16,
    pub name: String,
    pub transport: String,
    pub connected: bool,
    pub is_simulated: bool,
    pub last_health: Option<DeviceHealthReport>,
}

/// Registry tracking connected devices and the currently active preview/output slot.
#[derive(Debug, Clone)]
pub struct DeviceRegistry {
    slots: Vec<DeviceSlot>,
    active_id: Option<u16>,
    next_id: u16,
}

impl Default for DeviceRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl DeviceRegistry {
    pub fn new() -> Self {
        Self {
            slots: Vec::new(),
            active_id: None,
            next_id: 1,
        }
    }

    /// Inserts or updates a real (non-simulated) device slot and returns its slot ID.
    pub fn upsert_device(&mut self, name: &str, transport: &str, connected: bool) -> u16 {
        let name_trimmed = name.trim();
        let existing_idx = self.slots.iter().position(|s| {
            if s.is_simulated {
                return false;
            }
            let sn = s.name.trim();
            sn.eq_ignore_ascii_case(name_trimmed)
                || (sn.len() >= 3
                    && name_trimmed.len() >= 3
                    && (sn.ends_with(name_trimmed) || name_trimmed.ends_with(sn)))
        });

        if connected {
            // Single active real USB/Wi-Fi session: mark other real slots disconnected so
            // stale aliases (e.g. "A065" vs "Nothing A065") never pile up as duplicates.
            for (idx, slot) in self.slots.iter_mut().enumerate() {
                if !slot.is_simulated && Some(idx) != existing_idx {
                    slot.connected = false;
                }
            }
        }

        let id = if let Some(idx) = existing_idx {
            let slot = &mut self.slots[idx];
            if name_trimmed.len() > slot.name.len() {
                slot.name = name_trimmed.to_string();
            }
            slot.transport = transport.to_string();
            slot.connected = connected;
            slot.id
        } else {
            let id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1).max(1);
            self.slots.push(DeviceSlot {
                id,
                name: name_trimmed.to_string(),
                transport: transport.to_string(),
                connected,
                is_simulated: false,
                last_health: None,
            });
            id
        };

        if connected {
            self.active_id = Some(id);
            self.remove_disconnected_real();
        }
        id
    }

    /// Removes all disconnected real devices, adjusting `active_id` if necessary.
    pub fn remove_disconnected_real(&mut self) {
        self.slots.retain(|s| s.is_simulated || s.connected);
        if let Some(active) = self.active_id {
            if !self.slots.iter().any(|s| s.id == active) {
                self.active_id = self.slots.first().map(|s| s.id);
            }
        }
    }

    /// Adds or removes a simulated second device slot for multi-device UI testing.
    ///
    /// Returns `true` if the simulated device is now present, `false` if it was removed.
    pub fn toggle_demo_second_device(&mut self) -> bool {
        if let Some(pos) = self.slots.iter().position(|s| s.is_simulated) {
            let removed = self.slots.remove(pos);
            if self.active_id == Some(removed.id) {
                self.active_id = self.slots.first().map(|s| s.id);
            }
            false
        } else {
            let id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1).max(1);
            self.slots.push(DeviceSlot {
                id,
                name: DEMO_DEVICE_NAME.to_string(),
                transport: DEMO_DEVICE_TRANSPORT.to_string(),
                connected: true,
                is_simulated: true,
                last_health: Some(DeviceHealthReport {
                    battery_percent: 76,
                    charging_state: 0,
                    battery_temp_decideg_c: 368,
                    android_thermal_status: 0,
                    cpu_usage_pct: 22,
                    tx_video_fps_x10: 300,
                    tx_bitrate_kbps: 2400,
                    encoder_dropped_frames: 0,
                }),
            });
            if self.active_id.is_none() {
                self.active_id = Some(id);
            }
            true
        }
    }

    /// Selects an existing slot as the active device. Returns `true` if found.
    pub fn select_active(&mut self, id: u16) -> bool {
        if self.slots.iter().any(|s| s.id == id) {
            self.active_id = Some(id);
            true
        } else {
            false
        }
    }

    pub fn active(&self) -> Option<&DeviceSlot> {
        let id = self.active_id?;
        self.slots.iter().find(|s| s.id == id)
    }

    pub fn active_id(&self) -> Option<u16> {
        self.active_id
    }

    pub fn devices(&self) -> &[DeviceSlot] {
        &self.slots
    }

    pub fn set_health(&mut self, id: u16, report: DeviceHealthReport) {
        if let Some(slot) = self.slots.iter_mut().find(|s| s.id == id) {
            slot.last_health = Some(report);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_switch_and_toggle_demo_device() {
        let mut reg = DeviceRegistry::new();
        assert!(reg.active().is_none());

        let id1 = reg.upsert_device("Galaxy S24", "USB ADB", true);
        assert_eq!(reg.active_id(), Some(id1));
        assert_eq!(reg.devices().len(), 1);

        // Toggle demo 2nd device ON
        assert!(reg.toggle_demo_second_device());
        assert_eq!(reg.devices().len(), 2);
        let id2 = reg.devices()[1].id;
        assert!(reg.devices()[1].is_simulated);

        // Switch active to demo device
        assert!(reg.select_active(id2));
        assert_eq!(reg.active().unwrap().name, DEMO_DEVICE_NAME);
        assert!(!reg.select_active(9999));

        // Upsert health report for real device
        reg.set_health(
            id1,
            DeviceHealthReport {
                battery_percent: 91,
                charging_state: 1,
                battery_temp_decideg_c: 342,
                android_thermal_status: 0,
                cpu_usage_pct: 18,
                tx_video_fps_x10: 600,
                tx_bitrate_kbps: 4500,
                encoder_dropped_frames: 1,
            },
        );
        assert_eq!(reg.devices()[0].last_health.as_ref().unwrap().battery_percent, 91);

        // Toggle demo OFF should fall back active to id1
        assert!(!reg.toggle_demo_second_device());
        assert_eq!(reg.devices().len(), 1);
        assert_eq!(reg.active_id(), Some(id1));

        // Disconnect and prune
        reg.upsert_device("Galaxy S24", "USB ADB", false);
        reg.remove_disconnected_real();
        assert!(reg.devices().is_empty());
        assert!(reg.active().is_none());
    }
}
