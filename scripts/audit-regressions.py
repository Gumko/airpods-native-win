"""Offline regression checks. Only the temporary copy is instrumented.
Failures mark divergences from the conditions in docs/AUDIT-2026-12-20.md.
Neither the installed service nor any Windows audio device is used by these tests.
"""
from pathlib import Path
import shutil
import subprocess
import tempfile
import os

os.chdir(Path(__file__).resolve().parents[1])
Path("target").mkdir(exist_ok=True)
root = Path(tempfile.mkdtemp(prefix="audit-", dir="target")).resolve()
print("Isolated sources:", root, flush=True)
for path in ("Cargo.toml","Cargo.lock"):
    shutil.copyfile(path, root/path)
shutil.copytree("crates",root/"crates",dirs_exist_ok=True)
app=root/"crates/airpods-app/src"
p=app/"studio_runner.rs"
s=p.read_text("utf8")
s=s.replace("WasapiRenderWorker,","").replace("find_wasapi_endpoint_id, reset_a2dp_after_mic,","").replace("use airpods_audio::{enforce_hd_mic_route, query_audio_status};\n","")
s=s[:s.index('struct PipeGuard(')] + """
static DISCOVERING: AtomicBool = AtomicBool::new(false);
static POLLS_DURING_REPAIR: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static REPAIRING: AtomicBool = AtomicBool::new(false);
struct PipeGuard;
impl PipeGuard {
    fn open()->Result<Self,String>{Ok(Self)}
    fn send_jitter_buffer(&self,_:JitterBuffer,_:u64)->Result<(),String>{panic!("old proxy")}
    fn send_studio(&self,_:bool,id:u8)->Result<(),String>{
        DISCOVERING.store(id==255, Ordering::SeqCst);
        Ok(())
    }
    fn poll_lines(&self,_:&mut Vec<u8>)->Result<Vec<ServiceToClient>,String>{
        thread::sleep(Duration::from_millis(1));
        if REPAIRING.load(Ordering::SeqCst) {
            POLLS_DURING_REPAIR.fetch_add(1,Ordering::SeqCst);
        }
        Ok(vec![ServiceToClient::Status{
        container:None,product_id:None,
        aap_connected:true,safe_mode:false,acl_handle:Some(1),
        keepalive_suspended:false,
        packets_rx:0,packets_tx:0,adapter_taken:true,ble_proximity:true,le_scan_enabled:None,
        last_disconnect_reason:None,last_error:None}])
    }
}
fn find_wasapi_endpoint_id(_: &str,_:bool)->Result<(String,String),String>{Ok(("mock".into(),"mock".into()))}
fn query_audio_status()->airpods_audio::AudioStatusSnapshot{airpods_audio::AudioStatusSnapshot::default()}
fn enforce_hd_mic_route(_: &airpods_audio::AudioStatusSnapshot)->bool{false}
fn reset_a2dp_after_mic()->bool{
    REPAIRING.store(true,Ordering::SeqCst);
    thread::sleep(Duration::from_millis(200));
    REPAIRING.store(false,Ordering::SeqCst);
    true
}
struct WasapiRenderWorker;
impl WasapiRenderWorker{
    fn start(_:String,_:Arc<DriftRingBuffer>,_:Option<Arc<SpatialParams>>)->Result<Self,String>{Ok(Self)}
    fn is_alive(&self)->bool{true}
}
""" + s[s.index('fn begin_audio_repair('):]
s+="""
#[test]
fn audit_studio_mute_indicator_matches_dsp_on_restart(){
  let mut c = StudioController::new(Arc::new(||{}));
  let wait = |pred: &dyn Fn()->bool| {
    for _ in 0..200 {if pred(){return} thread::sleep(Duration::from_millis(5))}
    panic!("timeout");
  };
  c.start(true,100);
  wait(&|| c.is_running());
  c.update_desired(|d| d.mic=true);
  wait(&|| c.snapshot().active_mic);
  c.toggle_mute();
  assert!(c.snapshot().mic_muted && c.voice_ring.is_muted());
  c.update_desired(|d| d.tracking=true);
  wait(&|| DISCOVERING.load(Ordering::SeqCst));
  // The fake sensor never answers. An independent mic request must still be handled.
  c.update_desired(|d| { d.mic=false; d.tracking=false; });
  wait(&|| !c.snapshot().active_mic);
  wait(&|| POLLS_DURING_REPAIR.load(Ordering::SeqCst)>1);
  c.update_desired(|d| d.mic=true);
  wait(&|| c.snapshot().active_mic);
  thread::sleep(Duration::from_millis(100));
  assert_eq!(c.snapshot().mic_muted,c.voice_ring.is_muted(),"UI vs DSP");
}
"""
p.write_text(s,"utf8")
def add(p,s):
    p.write_text(p.read_text("utf8")+"\n"+s,"utf8")
add(app/"low_battery.rs","""
#[test]
fn audit_stale_reading_never_rearms_warning(){
    let mut snap=AirPodsSnapshot::default();
    snap.classic_connected=true;
    snap.aap_connected=true;
    snap.left.level=BatteryLevel::Percent(19);
    let mut n=LowBatteryNotifier::new();
    assert!(n.evaluate(&snap, Language::Ru).is_some());
    snap.left.level=BatteryLevel::Percent(30);
    snap.left.level_cached=true;
    assert!(n.evaluate(&snap, Language::Ru).is_none());
    snap.left.level=BatteryLevel::Percent(19);
    snap.left.level_cached=false;
    assert_eq!(n.evaluate(&snap, Language::Ru),None);
}
""")
add(app/"ui/popup.rs","""
#[test]
fn audit_no_rotation_when_both_worn(){
  let mut s=AirPodsSnapshot::default();
  s.left.ear_state=airpods_protocol::EarState::InEar;
  s.right.ear_state=airpods_protocol::EarState::InEar;
  assert!(!grouped(&s));
}
""")
add(root/"crates/airpods-protocol/src/state.rs","""
#[test]
fn audit_aap_name_does_not_follow_different_pid(){
    let mut f=TelemetryFusion::new(FusionConfig::default());
    f.update_pnp(Some("One".into()),Some(0x2030),true,true);
    f.ingest_aap_event(&AapEvent::DeviceNameChanged("Old".into()),Instant::now());
    f.set_aap_status(false,false);
    f.update_pnp(Some("Two".into()),Some(0x200e),true,true);
    assert_eq!(f.snapshot(Instant::now()).device_name,"Two");
}
#[test]
fn audit_case_level_does_not_follow_different_pid(){
    let mut f=TelemetryFusion::new(FusionConfig::default());
    let t=Instant::now();
    f.update_pnp(Some("One".into()),Some(0x2030),true,true);
    let event=crate::decode_aap_packet(&[4,0,4,0,4,0,3,2,1,81,2,1,4,1,79,1,1,8,1,37,2,1]).unwrap();
    f.ingest_aap_event(&event,t);
    assert_eq!(f.snapshot(t).case_level,BatteryLevel::Percent(37));
    f.set_aap_status(false,false);
    f.update_pnp(Some("Two".into()),Some(0x200e),true,true);
    assert_eq!(f.snapshot(t).case_level,BatteryLevel::Unknown);
}
""")
add(root/"crates/airpods-protocol/src/state.rs","""
#[test]
fn audit_firmware_not_device_name(){
    let mut f=TelemetryFusion::new(FusionConfig::default());
    let t=Instant::now();
    f.ingest_aap_event(&AapEvent::Metadata{strings:vec!["AirPods 5".into(),"A3439".into(),"7B21".into()]},t);
    assert_eq!(f.snapshot(t).firmware_version.as_deref(), Some("7B21"));
}
#[test]
fn audit_serial_not_device_name(){
    let mut f=TelemetryFusion::new(FusionConfig::default());
    let t=Instant::now();
    f.ingest_aap_event(&AapEvent::Metadata{strings:vec!["RUSLAN2026".into(),"A3439".into(),"AB12345678CD".into(),"7B21".into()]},t);
    assert_eq!(f.snapshot(t).case_serial.as_deref(), Some("AB12345678CD"));
}
""")
add(root/"crates/airpods-audio/src/studio.rs","""
#[test]
fn audit_instant_mute_without_test_only_ring_reset(){
    let mut dsp = VoiceProcessor::new(false);
    let ring = DriftRingBuffer::new(VOICE_CAPACITY,VOICE_TARGET_FILL);
    dsp.process_into(&[0.3;VOICE_TARGET_FILL],&ring);
    dsp.set_muted(true);
    dsp.process_into(&[0.3;480],&ring);
    let mut buffer=[[0.;2];480];
    ring.read_into(&mut buffer,None);
    assert_eq!(buffer[0][0],0.);
}
""")
add(app/"audio_recovery.rs","""
#[test]
fn audit_audio_reprobes_after_temporary_unavailability(){
    let t=Instant::now();
    let mut r=AudioRecovery::default();
    r.observe(t,Some("A"));
    for i in 1..=3 {
        let n=t+Duration::from_secs(i);
        let Some(Action::Probe(_,generation))=r.next(n,true) else {panic!()};
        r.probed(n,generation,Err(false));
    }
    let n=t+Duration::from_secs(60);
    r.observe(n,Some("A"));
    assert!(matches!(r.next(n,true),Some(Action::Probe(..))));
}
""")
assert "PipeGuard(HANDLE)" not in p.read_text("utf8")
assert "fn reset_a2dp_after_mic()->bool{" in p.read_text("utf8")
# MSVC receives an extended-length manifest path and cannot normalize mixed separators.
build_dir = (Path("target") / "audit-build").resolve()
cmd = ["cargo", "test", "--manifest-path", str(root/"Cargo.toml"),
       "--locked", "--offline", "--target-dir", str(build_dir),
       "--no-fail-fast", "-p", "airpods-app", "-p", "airpods-protocol",
       "-p", "airpods-audio", "audit_"]
with (root/"results.txt").open("wb") as out:
    result = subprocess.run(cmd, stdout=out, stderr=subprocess.STDOUT)
print((root/"results.txt").read_text("utf8",errors="replace")[-4200:])
raise SystemExit(result.returncode)
