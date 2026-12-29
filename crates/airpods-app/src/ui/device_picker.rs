//! Selection runs on the existing audio worker. The picker uses a container
//! ID for every click, so rescans cannot change the meaning of a row number.
use airpods_audio::coreaudio::{prepare_stereo_output, select_stereo_output};
use airpods_protocol::ipc::SwitchOutcome;
use airpods_transport::ipc_client::request_device_switch;
use airpods_transport::pnp::{PairedAirPodsInfo, SERVICE_CONTAINER, paired_airpods};
use std::time::{Duration, Instant};

pub(super) const PAGE_SIZE: usize = 6;

#[derive(Debug, Default)]
pub(super) struct Picker {
    pub enabled: bool,
    pub loading: bool,
    pub selecting: Option<[u8; 16]>,
    pub devices: Vec<PairedAirPodsInfo>,
    pub page: usize,
}

impl Picker {
    pub fn pages(&self) -> usize {
        self.devices.len().div_ceil(PAGE_SIZE).max(1)
    }

    pub fn label(&self, index: usize) -> String {
        let pair = &self.devices[index];
        let name = pair.name.trim();
        let name = if name.is_empty() { "AirPods" } else { name };
        if self
            .devices
            .iter()
            .filter(|other| other.name == pair.name)
            .count()
            > 1
        {
            // Stable order on equal names comes from the container-sorted map.
            let n = self.devices[..index]
                .iter()
                .filter(|other| other.name == pair.name)
                .count()
                + 1;
            format!("#{n}  {name}")
        } else {
            name.to_owned()
        }
    }
}

pub(super) struct Selected {
    pub pair: PairedAirPodsInfo,
    pub via_proxy: bool,
    pub routed: bool,
}

pub(super) fn select(
    id: [u8; 16],
    previous: Option<[u8; 16]>,
    expect_service: bool,
) -> Result<Selected, SwitchOutcome> {
    select_with(
        id,
        paired_airpods(),
        prepare_stereo_output,
        |id| handoff(previous, id, expect_service),
        select_stereo_output,
    )
}

fn handoff(
    previous: Option<[u8; 16]>,
    id: [u8; 16],
    expect_service: bool,
) -> Result<bool, SwitchOutcome> {
    let via_proxy = request_device_switch(previous, id, expect_service)?;
    if via_proxy {
        // The service retires the old telemetry pipe at handoff. Wait until
        // its replacement confirms the target before touching Windows defaults.
        let deadline = Instant::now() + Duration::from_secs(4);
        while *SERVICE_CONTAINER.lock().unwrap() != Some(id) {
            if Instant::now() >= deadline {
                return Err(SwitchOutcome::TimedOut);
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }
    Ok(via_proxy)
}

fn select_with(
    id: [u8; 16],
    devices: Vec<PairedAirPodsInfo>,
    prepare: impl FnOnce([u8; 16]) -> Result<(), String>,
    switch: impl FnOnce([u8; 16]) -> Result<bool, SwitchOutcome>,
    route: impl FnOnce([u8; 16]) -> Result<(), String>,
) -> Result<Selected, SwitchOutcome> {
    let mut pair = devices
        .into_iter()
        .find(|p| p.container == Some(id))
        .ok_or(SwitchOutcome::Unavailable)?;
    // Connecting a sleeping pair can fail. Keep the current controls and
    // Windows defaults until the selected output is ready.
    prepare(id).map_err(|_| SwitchOutcome::Unavailable)?;
    pair.classic_connected = true;
    let via_proxy = switch(id)?;
    let routed = route(id).is_ok();
    Ok(Selected {
        pair,
        via_proxy,
        routed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(id: u8) -> PairedAirPodsInfo {
        PairedAirPodsInfo {
            name: "AirPods".into(),
            container: Some([id; 16]),
            bt_address: u64::from(id),
            product_id: Some(0x2027),
            product_id_matches_address: true,
            classic_connected: false,
            aap_service_present: true,
        }
    }

    #[test]
    fn reordered_devices_still_connect_control_and_route_the_clicked_pair_in_order() {
        let order = std::cell::RefCell::new(Vec::new());
        let selected = select_with(
            [2; 16],
            vec![pair(2), pair(1)],
            |id| {
                order.borrow_mut().push(("prepare", id));
                Ok(())
            },
            |id| {
                order.borrow_mut().push(("switch", id));
                Ok(true)
            },
            |id| {
                order.borrow_mut().push(("route", id));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            order.into_inner(),
            [
                ("prepare", [2; 16]),
                ("switch", [2; 16]),
                ("route", [2; 16])
            ]
        );
        assert_eq!(selected.pair.bt_address, 2);
        assert!(selected.routed && selected.via_proxy);
    }

    #[test]
    fn stale_or_sleeping_pair_and_rejected_proxy_never_change_default_output() {
        assert!(
            select_with(
                [2; 16],
                vec![pair(1)],
                |_| panic!(),
                |_| panic!(),
                |_| panic!()
            )
            .is_err()
        );
        assert!(
            select_with(
                [2; 16],
                vec![pair(2)],
                |_| Err("asleep".into()),
                |_| panic!(),
                |_| panic!()
            )
            .is_err()
        );
        for error in [
            SwitchOutcome::Busy,
            SwitchOutcome::Unavailable,
            SwitchOutcome::Unsupported,
            SwitchOutcome::TimedOut,
            SwitchOutcome::RestoreFailed,
        ] {
            let result = select_with(
                [2; 16],
                vec![pair(2)],
                |_| Ok(()),
                |_| Err(error),
                |_| panic!(),
            );
            assert_eq!(result.err(), Some(error));
        }
        let partial = select_with(
            [2; 16],
            vec![pair(2)],
            |_| Ok(()),
            |_| Ok(true),
            |_| Err("lost".into()),
        )
        .unwrap();
        assert!(partial.via_proxy && !partial.routed);
    }

    #[test]
    fn duplicate_names_never_expose_addresses_and_the_last_page_is_reachable() {
        let mut picker = Picker::default();
        picker.devices.extend((1..=7).map(pair));
        assert_eq!(picker.pages(), 2);
        assert_eq!(picker.label(0), "#1  AirPods");
        assert_eq!(picker.label(6), "#7  AirPods");
        picker.devices.truncate(1);
        assert_eq!(picker.pages(), 1);
        assert_eq!(picker.label(0), "AirPods");
    }
}
