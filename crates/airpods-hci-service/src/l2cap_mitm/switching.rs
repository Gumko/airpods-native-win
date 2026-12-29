//! Handoff between two Classic links on the same physical controller.
//! Only the selected link owns private CIDs. The others remain Windows-owned.
use super::*;

#[derive(Default)]
pub(super) struct ClassicLink {
    pub address: [u8; 6],
    pub encrypted: bool,
    pub outstanding: usize,
    pub remaining: usize,
    pub(super) avdtp: AvdtpMonitor,
}

pub(super) fn remaining(previous: usize, pb: u16, data: &[u8]) -> usize {
    match pb {
        1 => previous.saturating_sub(data.len()),
        0 | 2 if data.len() >= 2 => {
            let total = 4 + u16::from_le_bytes([data[0], data[1]]) as usize;
            total.saturating_sub(data.len())
        }
        _ => 0,
    }
}

impl ClassicLink {
    // Remember the signaling CIDs and playback state even when Windows started
    // the stream before the user opened the picker. Never retain audio payloads.
    pub fn observe(&mut self, from_windows: bool, pb: u16, data: &[u8]) {
        if from_windows {
            self.remaining = remaining(self.remaining, pb, data);
        }
        if !matches!(pb, 0 | 2) {
            return;
        }
        let [a, b, c, d, rest @ ..] = data else {
            return;
        };
        let Some(mut pdu) = rest.get(..usize::from(u16::from_le_bytes([*a, *b]))) else {
            return;
        };
        let cid = u16::from_le_bytes([*c, *d]);
        if cid == L2CAP_SIGNALING_CID {
            while let [code, id, lo, hi, tail @ ..] = pdu {
                let len = usize::from(u16::from_le_bytes([*lo, *hi]));
                let Some((body, next)) = tail.split_at_checked(len) else {
                    break;
                };
                if !from_windows || !self.avdtp.defer_signaling(*code, *id, body) {
                    self.avdtp.signaling(from_windows, *code, *id, body);
                }
                pdu = next;
            }
        } else if !from_windows || !self.avdtp.defer_reply(cid, pdu) {
            self.avdtp.observe(from_windows, cid, pdu);
        }
    }
}

impl L2capMitm {
    fn other_handle(&self, address: u64) -> Option<u16> {
        let mut matching = self
            .other_classic
            .iter()
            .filter(|(_, link)| link.address == address.to_le_bytes()[..6]);
        let (&handle, link) = matching.next()?;
        (link.encrypted && matching.next().is_none()).then_some(handle)
    }

    pub fn begin_switch(&mut self, address: u64) -> bool {
        let Some(handle) = self.other_handle(address) else {
            return false;
        };
        if address == 0
            || address >> 48 != 0
            || self.target_bd_addr == address.to_le_bytes()[..6]
            || self.switch_target.is_some()
            || self.rx_buffering_for_us
            || matches!(
                self.state,
                L2capState::ConnReqSent { .. } | L2capState::Configuring { .. }
            )
        {
            return false;
        }
        self.switch_target = Some((address, handle));
        self.disconnect_aap_cleanly();
        true
    }

    /// Called under the same mutex used for the two USB readers and Bulk OUT.
    /// Wait for the peer's close reply and all private
    /// credits. Windows can continue streaming on either link throughout.
    pub fn finish_switch(&mut self, address: u64) -> bool {
        let Some((expected, handle)) = self.switch_target else {
            return false;
        };
        if address != expected
            || self.other_handle(address) != Some(handle)
            || self.switch_close.is_some()
            || self.last_tx.is_some()
            || self.rx_buffering_for_us
            || !self.private_channel_drained()
        {
            return false;
        }
        let next = self.other_classic.remove(&handle).unwrap();
        if let Some(old) = self.acl_handle {
            self.other_classic.insert(
                old,
                ClassicLink {
                    address: self.target_bd_addr,
                    encrypted: self.encrypted,
                    outstanding: self.in_flight.len(),
                    remaining: self.windows_fragment_remaining,
                    avdtp: std::mem::take(&mut self.avdtp),
                },
            );
        }
        self.reset_link();
        self.switch_target = None;
        self.target_bd_addr = next.address;
        self.acl_handle = Some(handle);
        self.encrypted = next.encrypted;
        self.in_flight.resize(next.outstanding, AclOwner::Windows);
        self.windows_fragment_remaining = next.remaining;
        self.avdtp = next.avdtp;
        self.last_disconnect_reason = None;
        self.diag_events.clear();
        self.packets_rx = 0;
        self.packets_tx = 0;
        if !self.safe_mode {
            self.initiate_l2cap_aap(handle);
        }
        true
    }

    pub fn cancel_switch(&mut self) {
        if self.switch_target.take().is_some() {
            self.switch_close = None;
            if !self.safe_mode
                && self.encrypted
                && let Some(handle) = self.acl_handle
            {
                self.initiate_l2cap_aap(handle);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connected(m: &mut L2capMitm, handle: u8, addr: u8, encrypted: u8) {
        let evt = [3, 11, 0, handle, 0, addr, 0, 0, 0, 0, 0, 1, encrypted];
        assert_eq!(m.on_hci_event(&evt), MitmEventAction::Forward(evt.to_vec()));
    }

    fn complete(m: &mut L2capMitm, handle: u8, count: u8) -> MitmEventAction {
        m.on_hci_event(&[0x13, 5, 1, handle, 0, count, 0])
    }

    #[test]
    fn losing_the_old_acl_cannot_release_an_unfinished_candidate_write() {
        for success in [false, true] {
            let mut m = L2capMitm::new(1);
            connected(&mut m, 10, 1, 0);
            connected(&mut m, 20, 2, 1);
            m.encrypted = true;
            m.state = L2capState::Open { remote_cid: 0x66 };
            assert!(m.begin_windows_tx(&[20, 0, 5, 0, 3, 0, 0x43, 0, 1]));
            assert!(m.begin_switch(2));
            m.on_hci_event(&[5, 4, 0, 10, 0, 0x13]);
            assert!(!m.finish_switch(2));
            if success {
                m.finish_bulk_write();
            } else {
                m.abort_tx();
            }
            assert!(m.finish_switch(2));
            assert_eq!(m.total_classic_in_flight(), usize::from(success));
            if success {
                assert!(m.pop_tx_acl().is_none());
                assert!(m.begin_windows_tx(&[20, 0x10, 2, 0, 2, 3]));
                m.finish_bulk_write();
            }
            assert_eq!(m.pop_tx_acl().unwrap()[8], L2CAP_CONN_REQ);
        }
    }

    #[test]
    fn switch_inherits_only_committed_playback_transitions() {
        for success in [false, true] {
            let mut m = L2capMitm::new(1);
            connected(&mut m, 10, 1, 0);
            connected(&mut m, 20, 2, 1);
            let mut playback = test_playback_link().avdtp;
            playback.streaming = Some(playback.accepted.as_ref().unwrap().0);
            m.other_classic.get_mut(&20).unwrap().avdtp = playback;
            m.on_acl_rx(&build_acl_l2cap_rx(20, 0x41, &[0x30, AVDTP_SUSPEND, 4]));
            let reply = build_acl_l2cap(20, 0x51, &[0x32, AVDTP_SUSPEND]);
            assert!(m.begin_windows_tx(&reply));
            assert!(m.begin_switch(2));
            assert!(!m.finish_switch(2));
            if success {
                m.finish_bulk_write();
            } else {
                m.abort_tx();
            }
            assert!(m.finish_switch(2));
            assert_eq!(m.avdtp.streaming.is_some(), !success);
        }
    }

    #[test]
    fn switch_preserves_both_credit_ledgers_and_fragment_boundaries() {
        let mut m = L2capMitm::new(1);
        connected(&mut m, 10, 1, 0);
        connected(&mut m, 20, 2, 0);
        connected(&mut m, 30, 3, 1);
        assert!(!m.begin_switch(2));
        m.on_hci_event(&[8, 4, 0, 20, 0, 1]);
        let partial = [20, 0, 5, 0, 3, 0, 0x43, 0, 1];
        assert!(m.begin_windows_tx(&partial));
        m.finish_bulk_write();
        m.begin_windows_tx(&build_acl_l2cap_rx(10, 0x44, &[1]));
        m.finish_bulk_write();
        m.state = L2capState::Open { remote_cid: 0x66 };
        m.aap_stage = AapInitStage::Subscribed;
        assert!(m.begin_switch(2));
        assert!(!m.finish_switch(2));
        let close = m.pop_tx_acl().unwrap();
        assert_eq!((close[0], close[8]), (10, L2CAP_DISCONN_REQ));
        m.finish_bulk_write();
        assert_eq!(
            complete(&mut m, 10, 2),
            MitmEventAction::Forward(vec![0x13, 5, 1, 10, 0, 1, 0])
        );
        assert!(!m.finish_switch(2));
        let reply = build_acl_l2cap_rx(10, 1, &[7, close[9], 4, 0, 0x66, 0, 1, 0x7f]);
        assert_eq!(m.on_acl_rx(&reply), MitmAclRxAction::Consume);
        m.begin_windows_tx(&build_acl_l2cap_rx(10, 0x44, &[2]));
        assert!(!m.finish_switch(2));
        m.finish_bulk_write();
        assert!(m.finish_switch(2));
        assert_eq!(m.acl_handle(), Some(20));
        assert_eq!(m.total_classic_in_flight(), 2);
        assert!(m.pop_tx_acl().is_none());
        m.begin_windows_tx(&[20, 0x10, 2, 0, 2, 3]);
        m.finish_bulk_write();
        let open = m.pop_tx_acl().unwrap();
        assert_eq!((open[0], open[8]), (20, L2CAP_CONN_REQ));
        assert_eq!(
            complete(&mut m, 20, 3),
            MitmEventAction::Forward(vec![0x13, 5, 1, 20, 0, 2, 0])
        );
        assert_eq!(
            complete(&mut m, 10, 1),
            MitmEventAction::Forward(vec![0x13, 5, 1, 10, 0, 1, 0])
        );
        let other = build_acl_l2cap_rx(30, 0x40, &[1, 2, 3]);
        assert_eq!(m.on_acl_rx(&other), MitmAclRxAction::Forward);
        assert_eq!(m.total_classic_in_flight(), 0);
    }

    #[test]
    fn switching_back_in_safe_mode_preserves_already_playing_windows_streams() {
        let mut m = L2capMitm::new(1);
        m.set_safe_mode(true);
        connected(&mut m, 10, 1, 1);
        connected(&mut m, 20, 2, 1);
        for (cid, req, rsp) in [
            (
                1,
                vec![2, 1, 4, 0, 0x19, 0, 0x41, 0],
                vec![3, 1, 8, 0, 0x51, 0, 0x41, 0, 0, 0, 0, 0],
            ),
            (0x51, vec![0x10, 7, 4], vec![0x12, 7]),
        ] {
            m.begin_windows_tx(&build_acl_l2cap(20, cid, &req));
            m.finish_bulk_write();
            let acl = build_acl_l2cap_rx(20, if cid == 1 { 1 } else { 0x41 }, &rsp);
            assert_eq!(m.on_acl_rx(&acl), MitmAclRxAction::Forward);
        }
        for address in [2, 1, 2] {
            assert!(m.begin_switch(address) && m.finish_switch(address));
            assert!(m.is_safe_mode() && !m.has_pending_aap_tx());
            assert_eq!(m.avdtp.streaming.is_some(), address == 2);
        }
    }

    #[test]
    fn lost_candidate_and_handle_reuse_cannot_steal_the_old_connection() {
        let mut m = L2capMitm::new(1);
        connected(&mut m, 10, 1, 1);
        connected(&mut m, 20, 2, 1);
        assert!(!m.begin_switch(2)); // AAP is still opening.
        m.state = L2capState::Idle;
        m.tx_queue.clear();
        assert!(m.begin_switch(2));
        connected(&mut m, 30, 4, 1);
        assert!(!m.finish_switch(4));
        m.on_hci_event(&[5, 4, 0, 20, 0, 0x13]);
        connected(&mut m, 20, 3, 1);
        assert!(!m.finish_switch(2));
        connected(&mut m, 40, 2, 1);
        assert!(!m.finish_switch(2));
        m.cancel_switch();
        assert_eq!(m.pop_tx_acl().unwrap()[0], 10);
        m.reset_controller();
        assert!(!m.begin_switch(3));
    }
}
