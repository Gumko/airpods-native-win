# Studio OSC head tracking

Studio can send head orientation to a player on the same Windows PC. OSC carries only orientation. The player controls audio playback and binaural rendering.

## Using MacinDecode

1. Connect the AirPods over Bluetooth and start the Tier 1 proxy. In MacinDecode, choose software binaural playback or Windows object passthrough.
2. In the player's head tracking settings, choose **OSC (/ypr)** as the orientation source. Leave the listener on **127.0.0.1:8000**. Close other senders using that destination.
3. In AirPods Native, select **Studio → Enable → OSC**. Look straight ahead for the first 32 valid sensor samples. The sensor label shows the requested rate and the active UDP port.
4. Turn slowly and check the player's tracking indicator. Use **Recenter** in Studio to recalibrate all outputs. The player also has its own reference, which you can reset separately.

For AirPods Pro 3, use a proxy that reports the paired model and device container. Studio follows the primary earbud reported by the current pair and adjusts OSC pitch and roll automatically. Until the first primary or battery report, Studio uses the left-ear mapping. If the primary earbud changes during calibration, keep looking straight ahead while Studio collects 20 fresh samples. **Recenter** keeps the current ear selection. If switching earbuds drops the Bluetooth connection, enable Studio and OSC again after reconnection.

With the player's local reference cleared, looking up should give positive pitch, tilting the right ear toward the shoulder should give positive roll, and turning left should give positive yaw. Check one movement at a time.

Leave Studio's Spatial and HD Mic controls off when the player handles audio. This path does not require VB-CABLE.

## Controls and troubleshooting

- OSC starts off in every Studio session. Enabling OSC starts Head Track automatically. Turning off OSC leaves tracking and any other outputs running. Turn off Head Track to stop the sensor and all dependent outputs.
- OpenTrack on UDP port 4242 and OSC on UDP port 8000 can run simultaneously. Switching between them preserves calibration.
- The highlighted OSC button indicates that the sender is enabled. UDP provides no delivery acknowledgement. If the player is waiting, check the port, check that the angles are changing in Studio and make sure no other listener has bound port 8000.
- The sensor may deliver packets in batches. A receiver that uses the newest sample on each poll may process fewer updates than the number of packets sent.

## Wire format

Each 28-byte UDP datagram contains one OSC message addressed to `/ypr`. Bytes 0–7 contain the padded address, bytes 8–15 contain the padded type tag `,fff`, and bytes 16–27 contain three big-endian IEEE 754 float32 values in degrees, in yaw, pitch, roll order.

In right, forward, up coordinates, the receiver reconstructs the physical rotation as `Ry(roll) Rx(pitch) Rz(yaw)`. Studio uses the calibrated earbud mounting for services 14–16 and the fixed headband mounting for Max 2 service 6. OSC skips rejected spikes and leaves smoothing to the receiver. The UI and OpenTrack use their existing filtered angles, so their displayed numbers can differ from the OSC values during movement or a compound rotation.
