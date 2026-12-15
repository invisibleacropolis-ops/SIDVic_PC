//! The SIDVicious MIDI port: a virtual device in Windows MIDI Services that other
//! apps (DAWs included, through the classic WinMM ports too) see as a MIDI output
//! named "SIDVicious". What they send arrives as UMP: MIDI 1.0 messages go to the
//! rack as bytes (through the cartridge, like any input), MIDI 2.0 messages as
//! full-resolution events.

use std::sync::{Arc, Mutex};

use crate::engine::EngineCommand;
use crate::midi_io::{MidiBytes, MidiSender, PORT_INPUT, Ump, decode_ump, now_us, midi_channel};

type Tx = Arc<Mutex<Option<MidiSender>>>;

/// Hand one UMP to the rack.
fn deliver(tx: &Tx, words: &[u32]) {
    let Some(ump) = decode_ump(words) else { return };
    let Ok(mut guard) = tx.lock() else { return };
    let Some(tx) = guard.as_mut() else { return };
    let at_us = now_us();
    let m = match ump {
        Ump::Bytes(len, data) => MidiBytes { input: PORT_INPUT, at_us, len, data, event: None },
        Ump::Event(e) => MidiBytes { input: PORT_INPUT, at_us, len: 0, data: [0; 3], event: Some(e) },
    };
    let _ = tx.push(m);
}

#[cfg(windows)]
mod imp {
    use super::{Tx, deliver};
    use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
    use std::sync::Arc;
    use crate::midi2_bindings::Windows::Devices::Midi2::Enumeration::{MidiDeclaredEndpointInfo, MidiFunctionBlock, MidiFunctionBlockDirection, MidiFunctionBlockUIHint};
    use crate::midi2_bindings::Windows::Devices::Midi2::Transports::Virtual::{MidiVirtualDevice, MidiVirtualDeviceCreationConfig, MidiVirtualDeviceManager};
    use crate::midi2_bindings::Windows::Devices::Midi2::{IMidiMessageReceivedEventSource, MidiApi, MidiEndpointConnection, MidiMessageReceivedEventArgs, MidiSession, MidiGroup};
    use windows::Foundation::TypedEventHandler;
    use windows_core::HSTRING;

    struct NativePort {
        session: MidiSession,
        _connection: MidiEndpointConnection,
        _device: MidiVirtualDevice,
        message_token: i64,
    }

    impl Drop for NativePort {
        fn drop(&mut self) {
            let trace = std::env::var_os("SIDV_MIDI_TRACE").is_some();
            let _ = self._connection.RemoveMessageReceived(self.message_token);
            if trace { eprintln!("MIDI close: DisconnectEndpointConnection enter"); }
            self.session.DisconnectEndpointConnection(self._connection.ConnectionId());
            if trace { eprintln!("MIDI close: session.Close enter"); }
            let result = self.session.Close();
            if trace || result.is_err() { eprintln!("MIDI close: session.Close returned {result:?}"); }
        }
    }

    pub struct Port {
        stop: std::sync::mpsc::SyncSender<()>,
        closed: std::sync::mpsc::Receiver<()>,
    }

    impl Port {
        pub fn close(&self, timeout: std::time::Duration) -> Result<(), String> {
            let _ = self.stop.try_send(());
            self.closed.recv_timeout(timeout).map_err(|e| format!("MIDI worker shutdown: {e}"))
        }
    }

    impl Drop for Port {
        fn drop(&mut self) { let _ = self.stop.try_send(()); }
    }

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // This guard remains on the same worker that initialized WinRT.
            unsafe { windows::Win32::System::WinRT::RoUninitialize(); }
        }
    }

    // A native RPC cannot safely be cancelled by terminating a Rust thread.
    // Bound the caller's wait and allow at most one outstanding creation call.
    // If it eventually returns after timeout, the worker owns all cleanup.
    static INITIALIZING: AtomicBool = AtomicBool::new(false);
    const STARTUP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
    const STAGES: [&str; 8] = [
        "initialize WinRT", "EnsureServiceAvailable", "IsTransportAvailable",
        "prepare endpoint declaration", "MidiSession::Create", "CreateVirtualDevice",
        "CreateEndpointConnection", "open endpoint connection",
    ];

    struct Initializing;
    impl Drop for Initializing {
        fn drop(&mut self) { INITIALIZING.store(false, Ordering::Release); }
    }

    pub fn open(name: &str, instance: &str, tx: Tx) -> Result<Port, String> {
        if INITIALIZING.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return Err("a virtual-port creation call is still outstanding; existing MIDI inputs remain independent".into());
        }
        let initializing = Initializing;
        let name = name.to_owned();
        let instance = instance.to_owned();
        let stage = Arc::new(AtomicU8::new(0));
        let worker_stage = Arc::clone(&stage);
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
        let (stop, stopped) = std::sync::mpsc::sync_channel(1);
        let (closed_tx, closed) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new().name("sid-midi-port".into()).spawn(move || {
            let initialization_guard = initializing;
            let initialized = unsafe {
                windows::Win32::System::WinRT::RoInitialize(windows::Win32::System::WinRT::RO_INIT_MULTITHREADED)
            };
            if let Err(error) = initialized { let _ = ready_tx.send(Err(error.to_string())); return; }
            let _apartment = Apartment;
            let result = open_native(&name, &instance, tx, &worker_stage);
            drop(initialization_guard);
            match result {
                Ok(native) => {
                    if ready_tx.send(Ok(())).is_ok() { let _ = stopped.recv(); }
                    drop(native); // Session/endpoint release occurs before RoUninitialize.
                    drop(_apartment);
                    let _ = closed_tx.send(());
                }
                Err(error) => { let _ = ready_tx.send(Err(error)); }
            }
        }).map_err(|e| e.to_string())?;
        match ready_rx.recv_timeout(STARTUP_TIMEOUT) {
            Ok(result) => result?,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                let stage = STAGES[usize::from(stage.load(Ordering::Acquire))];
                return Err(format!("virtual-port startup exceeded 10 s at {stage}; the native call may still be pending. Existing MIDI inputs remain independent"));
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err("MIDI port worker stopped during initialization".into());
            }
        }
        Ok(Port { stop, closed })
    }

    fn open_native(name: &str, instance: &str, tx: Tx, stage: &AtomicU8) -> Result<NativePort, String> {
        let trace = |stage: &str| {
            if std::env::var_os("SIDV_MIDI_TRACE").is_some() { eprintln!("MIDI open: {stage}"); }
        };
        // The API is app-local (the DLL next to the exe); the service is Windows'.
        stage.store(1, Ordering::Release);
        trace("EnsureServiceAvailable: enter");
        if !MidiApi::EnsureServiceAvailable() {
            return Err("Windows MIDI Service is not available".into());
        }
        stage.store(2, Ordering::Release);
        trace("EnsureServiceAvailable: returned true; IsTransportAvailable: enter");
        if !MidiVirtualDeviceManager::IsTransportAvailable() {
            return Err("the virtual device transport is not available".into());
        }
        stage.store(3, Ordering::Release);
        trace("transport available; create endpoint information");
        let info = MidiDeclaredEndpointInfo::new().map_err(|e| e.to_string())?;
        info.SetName(&HSTRING::from(name));
        info.SetProductInstanceId(&HSTRING::from(instance));
        info.SetSpecificationVersionMajor(1);
        info.SetSpecificationVersionMinor(1);
        info.SetSupportsMidi10Protocol(true);
        info.SetSupportsMidi20Protocol(true);
        info.SetHasStaticFunctionBlocks(true);
        let config = MidiVirtualDeviceCreationConfig::CreateInstance(&HSTRING::from(name), &HSTRING::from("SIDVicious synth"), &HSTRING::from("SIDVicious"), &info).map_err(|e| e.to_string())?;
        let block = MidiFunctionBlock::new().map_err(|e| e.to_string())?;
        block.SetNumber(0);
        block.SetName(&HSTRING::from("SIDVicious input"));
        block.SetIsActive(true);
        block.SetDirection(MidiFunctionBlockDirection::BlockInput);
        block.SetUIHint(MidiFunctionBlockUIHint::Receiver);
        block.SetFirstGroup(&MidiGroup::CreateInstance(0).map_err(|e| e.to_string())?);
        block.SetGroupCount(1);
        config.FunctionBlocks().ok_or("no virtual function block collection")?.Append(&block).map_err(|e| e.to_string())?;
        if std::env::var_os("SIDV_MIDI_TRACE").is_some() {
            let json = config.ConfigJson().ok_or("no virtual endpoint configuration JSON")?;
            eprintln!("MIDI configuration: {}", json.Stringify().map_err(|e| e.to_string())?);
        }
        stage.store(4, Ordering::Release);
        trace("MidiSession::Create: enter");
        let session = MidiSession::Create(&HSTRING::from(name)).ok_or("could not open a MIDI session")?;
        stage.store(5, Ordering::Release);
        trace("CreateVirtualDevice: enter");
        let device = MidiVirtualDeviceManager::CreateVirtualDevice(&config).ok_or("could not create the virtual device")?;
        stage.store(6, Ordering::Release);
        trace("virtual device created; CreateEndpointConnection: enter");
        let connection = session.CreateEndpointConnection(&device.DeviceEndpointDeviceId()).ok_or("could not connect to the virtual device")?;
        trace("session and connection created; install callback");
        let _ = connection.AddMessageProcessingPlugin(&device);
        let handler = TypedEventHandler::<IMidiMessageReceivedEventSource, MidiMessageReceivedEventArgs>::new(move |_, args| {
            if let Some(a) = args.as_ref() {
                let mut w = [0u32; 4];
                let [w0, w1, w2, w3] = &mut w;
                let n = a.FillWords(w0, w1, w2, w3);
                deliver(&tx, &w[..usize::from(n.min(4))]);
            }
            Ok(())
        });
        let message_token = connection.MessageReceived(&handler).map_err(|e| e.to_string())?;
        stage.store(7, Ordering::Release);
        if !connection.Open() {
            return Err("could not open the virtual device".into());
        }
        trace("connection open");
        Ok(NativePort { session, _connection: connection, _device: device, message_token })
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Tx;

    pub struct Port;

    impl Port {
        pub fn close(&self, _timeout: std::time::Duration) -> Result<(), String> { Ok(()) }
    }

    pub fn open(_name: &str, _instance: &str, _tx: Tx) -> Result<Port, String> {
        Err("the SIDVicious port needs Windows MIDI Services".into())
    }
}

/// The port's state for the app: opening happens on a thread of its own (the MIDI
/// service can be slow, or stuck), so the window never waits for it.
pub enum PortStatus {
    Opening(std::sync::mpsc::Receiver<Result<VirtualPort, String>>),
    Open(VirtualPort),
    Failed(String),
    Off,
}

impl PortStatus {
    /// The future DAW/VST bridge is not a standalone startup dependency.
    /// Keep the native implementation available through an explicit opt-in.
    pub fn standalone() -> Self {
        if std::env::var("SIDV_VIRTUAL_PORT").as_deref() == Ok("1") {
            Self::start()
        } else {
            Self::Off
        }
    }

    pub fn start() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(VirtualPort::open());
        });
        Self::Opening(rx)
    }

    /// Pick up the result of `start`; true when the port just opened.
    pub fn poll(&mut self) -> bool {
        let Self::Opening(rx) = self else { return false };
        match rx.try_recv() {
            Ok(Ok(p)) => {
                *self = Self::Open(p);
                true
            }
            Ok(Err(e)) => {
                *self = Self::Failed(e);
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                *self = Self::Failed("the port thread stopped".into());
                false
            }
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Self::Opening(_) => "opening (waiting for Windows MIDI Service)".into(),
            Self::Open(_) => "open: other apps see \"SIDVicious\"".into(),
            Self::Failed(e) => format!("unavailable: {e}"),
            Self::Off => "off".into(),
        }
    }
}

/// The port while it is open.
pub struct VirtualPort {
    _port: imp::Port,
    tx: Tx,
}

impl VirtualPort {
    pub const NAME: &'static str = "SIDVicious";

    /// Publish the port (Err: why it could not be).
    pub fn open() -> Result<Self, String> {
        Self::open_named(Self::NAME, "SIDV-0001")
    }

    /// A distinct identity lets diagnostics avoid an existing app's endpoint.
    pub fn open_named(name: &str, instance: &str) -> Result<Self, String> {
        let tx: Tx = Arc::new(Mutex::new(None));
        let port = imp::open(name, instance, Arc::clone(&tx))?;
        Ok(Self { _port: port, tx })
    }

    /// Deliver into a (new) rack: a fresh queue, attached as input `PORT_INPUT`.
    pub fn attach(&self, unlimited: bool, emit: &mut impl FnMut(EngineCommand)) {
        let (tx, rx) = midi_channel(4096);
        if let Ok(mut g) = self.tx.lock() {
            *g = Some(tx);
        }
        emit(EngineCommand::AttachInput { input: PORT_INPUT, rx: Box::new(rx) });
        emit(EngineCommand::SetUnlimited { input: PORT_INPUT, on: unlimited });
    }

    pub fn dropped(&self) -> u64 {
        self.tx.lock().ok().and_then(|tx| tx.as_ref().map(MidiSender::dropped)).unwrap_or(0)
    }

    /// Explicit off-audio shutdown for diagnostics/hosts that need confirmation.
    /// Ordinary Drop signals the same worker without waiting on the GUI thread.
    pub fn close(self, timeout: std::time::Duration) -> Result<(), String> {
        self._port.close(timeout)
    }
}
