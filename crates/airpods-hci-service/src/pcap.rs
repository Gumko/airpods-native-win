use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// Wireshark PCAPNG LinkType for Bluetooth HCI UART transport with 4-byte direction pseudo-header.
const LINKTYPE_BLUETOOTH_HCI_H4_WITH_PHDR: u16 = 201;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
#[allow(dead_code)]
pub enum H4PacketType {
    Command = 0x01,
    AclData = 0x02,
    ScoData = 0x03,
    Event = 0x04,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HciDirection {
    /// Host -> Controller (TX)
    Sent = 0,
    /// Controller -> Host (RX)
    Received = 1,
}

/// Pure-Rust Wireshark-compatible PCAPNG logger for verifying AirPods 5 (`0x2030`) AAP traffic.
pub struct PcapNgWriter {
    out: BufWriter<File>,
}

impl PcapNgWriter {
    pub fn create<P: AsRef<Path>>(path: P) -> std::io::Result<Self> {
        if let Some(parent) = path.as_ref().parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let file = File::create(path)?;
        let mut writer = Self {
            out: BufWriter::new(file),
        };
        writer.write_section_header()?;
        writer.write_interface_description()?;
        writer.out.flush()?;
        Ok(writer)
    }

    fn write_section_header(&mut self) -> std::io::Result<()> {
        let block_len: u32 = 28;
        self.out.write_all(&0x0A0D_0D0Au32.to_le_bytes())?; // Block Type: SHB
        self.out.write_all(&block_len.to_le_bytes())?;
        self.out.write_all(&0x1A2B_3C4Du32.to_le_bytes())?; // Byte-Order Magic
        self.out.write_all(&1u16.to_le_bytes())?; // Major version
        self.out.write_all(&0u16.to_le_bytes())?; // Minor version
        self.out.write_all(&(-1i64).to_le_bytes())?; // Section length (unspecified)
        self.out.write_all(&block_len.to_le_bytes())?;
        Ok(())
    }

    fn write_interface_description(&mut self) -> std::io::Result<()> {
        let block_len: u32 = 20;
        self.out.write_all(&0x0000_0001u32.to_le_bytes())?; // Block Type: IDB
        self.out.write_all(&block_len.to_le_bytes())?;
        self.out
            .write_all(&LINKTYPE_BLUETOOTH_HCI_H4_WITH_PHDR.to_le_bytes())?;
        self.out.write_all(&0u16.to_le_bytes())?; // Reserved
        // Maximum ACL data plus ACL header, H4 type and direction pseudo-header.
        let snaplen = u32::from(u16::MAX) + 4 + 1 + 4;
        self.out.write_all(&snaplen.to_le_bytes())?; // SnapLen
        self.out.write_all(&block_len.to_le_bytes())?;
        Ok(())
    }

    pub fn write_hci_packet(
        &mut self,
        dir: HciDirection,
        pkt_type: H4PacketType,
        payload: &[u8],
    ) -> std::io::Result<()> {
        let ts_us = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_micros() as u64)
            .unwrap_or(0);
        let ts_high = (ts_us >> 32) as u32;
        let ts_low = (ts_us & 0xFFFF_FFFF) as u32;

        // 4-byte direction pseudo-header (big-endian u32) + 1-byte H4 type + payload
        let cap_len = (5 + payload.len()) as u32;
        let pad_len = (4 - (cap_len % 4)) % 4;
        let block_len = 32 + cap_len + pad_len;

        self.out.write_all(&0x0000_0006u32.to_le_bytes())?; // Block Type: EPB
        self.out.write_all(&block_len.to_le_bytes())?;
        self.out.write_all(&0u32.to_le_bytes())?; // Interface ID 0
        self.out.write_all(&ts_high.to_le_bytes())?;
        self.out.write_all(&ts_low.to_le_bytes())?;
        self.out.write_all(&cap_len.to_le_bytes())?;
        self.out.write_all(&cap_len.to_le_bytes())?;
        self.out.write_all(&(dir as u32).to_be_bytes())?;
        self.out.write_all(&[pkt_type as u8])?;
        self.out.write_all(payload)?;
        if pad_len > 0 {
            self.out.write_all(&[0u8; 3][..pad_len as usize])?;
        }
        self.out.write_all(&block_len.to_le_bytes())?;
        self.out.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_valid_pcapng_header_and_epb() {
        let tmp = std::env::temp_dir().join("airpods_pcapng_unit_test.pcapng");
        {
            let mut w = PcapNgWriter::create(&tmp).unwrap();
            w.write_hci_packet(HciDirection::Received, H4PacketType::Event, &[0x03, 0x0B, 0x00])
                .unwrap();
        }
        let data = std::fs::read(&tmp).unwrap();
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(&data[0..4], &0x0A0D_0D0Au32.to_le_bytes()); // SHB
        assert_eq!(&data[28..32], &0x0000_0001u32.to_le_bytes()); // IDB
        assert_eq!(&data[48..52], &0x0000_0006u32.to_le_bytes()); // EPB
    }
}

#[cfg(test)]
#[test]
fn pcap_snaplen_covers_full_acl_frame() {
    let file = std::env::temp_dir().join(format!("airpods-acl-{}.pcapng", std::process::id()));
    let mut packet = vec![0; 4 + u16::MAX as usize];
    packet[..4].copy_from_slice(&[1, 0, 0xff, 0xff]);
    let mut writer = PcapNgWriter::create(&file).unwrap();
    writer.write_hci_packet(HciDirection::Received, H4PacketType::AclData, &packet).unwrap();
    drop(writer);
    let bytes = std::fs::read(&file).unwrap();
    std::fs::remove_file(file).unwrap();
    let snaplen = u32::from_le_bytes(bytes[40..44].try_into().unwrap());
    let captured = u32::from_le_bytes(bytes[68..72].try_into().unwrap());
    assert!(captured <= snaplen);
}
