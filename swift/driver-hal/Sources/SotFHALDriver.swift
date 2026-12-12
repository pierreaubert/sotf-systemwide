// SotF HAL Driver - Swift Implementation
// A Core Audio HAL plugin that creates a virtual audio device
// Phases 1-5: Full implementation with shared memory for Rust engine integration

import Foundation
import CoreAudio
import os.log

// MARK: - Logging

private let logger = OSLog(subsystem: "org.spinorama.sotf-hal", category: "HALDriver")
private let kEnableVerboseHALProbeLogging = false
#if SOTF_AUDIO_TRACE
private var gZeroTimeLogCount: UInt64 = 0
private var gWriteMixDiagCount: UInt64 = 0
private var gEngineReadyTrackerState: UInt32 = 0
#endif

func halLog(_ message: String) {
    os_log("%{public}@", log: logger, type: .default, message)
}

func halDebugLog(_ message: @autoclosure () -> String) {
    guard kEnableVerboseHALProbeLogging else { return }
    os_log("%{public}@", log: logger, type: .debug, message())
}

#if SOTF_AUDIO_TRACE
private func engineReadyTrackerValue(_ engineReady: Bool) -> UInt32 {
    return engineReady ? 2 : 1
}
#endif

private func fourCC(_ value: UInt32) -> String {
    let chars = [
        Character(UnicodeScalar((value >> 24) & 0xFF)!),
        Character(UnicodeScalar((value >> 16) & 0xFF)!),
        Character(UnicodeScalar((value >> 8) & 0xFF)!),
        Character(UnicodeScalar(value & 0xFF)!)
    ]
    return String(chars)
}

private func scopeName(_ scope: UInt32) -> String {
    switch scope {
    case 0x676C6F62: return "glob"
    case 0x696E7074: return "inpt"
    case 0x6F757470: return "outp"
    case 0x2A2A2A2A: return "****"
    default: return fourCC(scope)
    }
}

// MARK: - Volume Conversion

/// Bottom of the advertised decibel range. The daemon applies the scalar
/// as linear gain, so the dB mapping is the honest gain curve
/// (20*log10(scalar)) floored at this value instead of a perceptual taper.
let kVolumeMinDecibels: Float32 = -48.0

func clampVolumeScalar(_ scalar: Float32) -> Float32 {
    guard scalar.isFinite else { return 1.0 }
    return min(1.0, max(0.0, scalar))
}

func volumeScalarToDecibels(_ scalar: Float32) -> Float32 {
    let clamped = clampVolumeScalar(scalar)
    guard clamped > 0 else { return kVolumeMinDecibels }
    return max(kVolumeMinDecibels, 20.0 * log10f(clamped))
}

func volumeDecibelsToScalar(_ decibels: Float32) -> Float32 {
    guard decibels.isFinite else { return 1.0 }
    let clamped = min(0.0, max(kVolumeMinDecibels, decibels))
    if clamped <= kVolumeMinDecibels { return 0.0 }
    return powf(10.0, clamped / 20.0)
}

// MARK: - Object IDs

private let kPlugInObjectID: AudioObjectID = 1
private let kDeviceObjectID: AudioObjectID = 2
private let kInputStreamObjectID: AudioObjectID = 3
private let kOutputStreamObjectID: AudioObjectID = 4
private let kVolumeControlObjectID: AudioObjectID = 5
private let kMuteControlObjectID: AudioObjectID = 6

// MARK: - Property Selectors (FourCC codes)

// Object properties
private let kSelector_Creator: UInt32             = 0x6F706C67  // 'oplg'
private let kSelector_ListenerAdded: UInt32       = 0x6C697361  // 'lisa'
private let kSelector_ListenerRemoved: UInt32     = 0x6C697372  // 'lisr'
private let kSelector_BaseClass: UInt32           = 0x62636C73  // 'bcls'
private let kSelector_Class: UInt32               = 0x636C6173  // 'clas'
private let kSelector_Owner: UInt32               = 0x73746476  // 'stdv'
private let kSelector_Name: UInt32                = 0x6C6E616D  // 'lnam'
private let kSelector_Manufacturer: UInt32        = 0x6C6D616B  // 'lmak'
private let kSelector_OwnedObjects: UInt32        = 0x6F776E64  // 'ownd'
private let kSelector_Identify: UInt32            = 0x6964656E  // 'iden'
private let kSelector_SerialNumber: UInt32        = 0x736E756D  // 'snum'
private let kSelector_FirmwareVersion: UInt32     = 0x6677766E  // 'fwvn'
private let kSelector_ControlList: UInt32         = 0x6374726C  // 'ctrl'
private let kSelector_CustomPropertyInfo: UInt32  = 0x63757374  // 'cust'

// Plugin properties
private let kSelector_BundleID: UInt32            = 0x70696964  // 'piid'
private let kSelector_DeviceList: UInt32          = 0x64657623  // 'dev#'
private let kSelector_ResourceBundle: UInt32      = 0x72737263  // 'rsrc'
private let kSelector_TranslateUID: UInt32        = 0x75696464  // 'uidd'
private let kSelector_BoxList: UInt32             = 0x626F7823  // 'box#'

// Device properties
private let kSelector_DeviceUID: UInt32           = 0x75696420  // 'uid '
private let kSelector_ModelUID: UInt32            = 0x6D756964  // 'muid'
private let kSelector_TransportType: UInt32       = 0x7472616E  // 'tran'
private let kSelector_RelatedDevices: UInt32      = 0x616B696E  // 'akin'
private let kSelector_ClockDomain: UInt32         = 0x636C6B64  // 'clkd'
private let kSelector_DeviceIsAlive: UInt32       = 0x6C69766E  // 'livn'
private let kSelector_DeviceIsRunning: UInt32     = 0x676F696E  // 'goin'
private let kSelector_CanBeDefault: UInt32        = 0x64666C74  // 'dflt'
private let kSelector_CanBeSystemDefault: UInt32  = 0x73666C74  // 'sflt'
private let kSelector_Latency: UInt32             = 0x6C746E63  // 'ltnc'
private let kSelector_Streams: UInt32             = 0x73746D23  // 'stm#'
private let kSelector_SafetyOffset: UInt32        = 0x73616674  // 'saft'
private let kSelector_NominalSampleRate: UInt32   = 0x6E737274  // 'nsrt'
private let kSelector_AvailableSampleRates: UInt32 = 0x6E737223 // 'nsr#'
private let kSelector_Icon: UInt32                = 0x69636F6E  // 'icon'
private let kSelector_IsHidden: UInt32            = 0x6869646E  // 'hidn'
private let kSelector_PreferredStereo: UInt32     = 0x64636832  // 'dch2'
private let kSelector_PreferredLayout: UInt32     = 0x73726E64  // 'srnd'
private let kSelector_ZeroTimePeriod: UInt32      = 0x72696E67  // 'ring'
private let kSelector_ClockAlgorithm: UInt32      = 0x636C6F6B  // 'clok'
private let kSelector_ClockIsStable: UInt32       = 0x63737462  // 'cstb'
private let kSelector_BufferFrameSize: UInt32     = 0x6673697A  // 'fsiz'
private let kSelector_BufferSizeRange: UInt32     = 0x66737A23  // 'fsz#'
private let kSelector_StreamConfig: UInt32        = 0x736C6179  // 'slay'
private let kSelector_ConfigApp: UInt32           = 0x63617070  // 'capp'
private let kSelector_DeviceCanBeDefault: UInt32  = 0x64666C74  // 'dflt' (same as CanBeDefault)

// Device volume properties (implemented via the volume/mute controls)
private let kSelector_VolumeScalar: UInt32        = 0x766F6C6D  // 'volm'
private let kSelector_VolumeDecibels: UInt32      = 0x766F6C64  // 'vold'
private let kSelector_VolumeRangeDecibels: UInt32 = 0x76646223  // 'vdb#'
private let kSelector_VolumeScalarToDecibels: UInt32 = 0x76326462  // 'v2db'
private let kSelector_VolumeDecibelsToScalar: UInt32 = 0x64623276  // 'db2v'
private let kSelector_Mute: UInt32                = 0x6D757465  // 'mute'

// Control properties
private let kSelector_ControlScope: UInt32        = 0x63736370  // 'cscp'
private let kSelector_ControlElement: UInt32      = 0x63656C6D  // 'celm'
private let kSelector_LevelScalarValue: UInt32    = 0x6C637376  // 'lcsv'
private let kSelector_LevelDecibelValue: UInt32   = 0x6C636476  // 'lcdv'
private let kSelector_LevelDecibelRange: UInt32   = 0x6C636472  // 'lcdr'
private let kSelector_LevelScalarToDecibels: UInt32 = 0x6C637364  // 'lcsd'
private let kSelector_LevelDecibelsToScalar: UInt32 = 0x6C636473  // 'lcds'
private let kSelector_BooleanValue: UInt32        = 0x6263766C  // 'bcvl'

// Stream properties
private let kSelector_StreamIsActive: UInt32      = 0x73616374  // 'sact'
private let kSelector_StreamDirection: UInt32     = 0x73646972  // 'sdir'
private let kSelector_TerminalType: UInt32        = 0x7465726D  // 'term'
private let kSelector_StartingChannel: UInt32     = 0x7363686E  // 'schn'
private let kSelector_VirtualFormat: UInt32       = 0x73666D74  // 'sfmt'
private let kSelector_AvailableVirtualFmts: UInt32 = 0x73666D61 // 'sfma'
private let kSelector_PhysicalFormat: UInt32      = 0x70667420  // 'pft '
private let kSelector_AvailablePhysicalFmts: UInt32 = 0x70667461 // 'pfta'

// Class IDs
private let kClassID_Object: UInt32               = 0x616F626A  // 'aobj'
private let kClassID_PlugIn: UInt32               = 0x61706C67  // 'aplg'
private let kClassID_Device: UInt32               = 0x61646576  // 'adev'
private let kClassID_Stream: UInt32               = 0x61737472  // 'astr'
private let kClassID_Control: UInt32              = 0x6163746C  // 'actl'
private let kClassID_LevelControl: UInt32         = 0x6C65766C  // 'levl'
private let kClassID_VolumeControl: UInt32        = 0x766C6D65  // 'vlme'
private let kClassID_BooleanControl: UInt32       = 0x746F676C  // 'togl'
private let kClassID_MuteControl: UInt32          = 0x6D757465  // 'mute'
private let kClassID_Wildcard: UInt32             = 0x2A2A2A2A  // '****'

// Transport types
private let kTransport_Virtual: UInt32            = 0x76697274  // 'virt'

// Terminal types
private let kTerminal_Microphone: UInt32          = 0x6D696372  // 'micr'
private let kTerminal_Speaker: UInt32             = 0x73706B72  // 'spkr'

// Scope constants
private let kScope_Global: UInt32                 = 0x676C6F62  // 'glob'
private let kScope_Input: UInt32                  = 0x696E7074  // 'inpt'
private let kScope_Output: UInt32                 = 0x6F757470  // 'outp'
private let kScope_Wildcard: UInt32               = 0x2A2A2A2A  // '****'

// IO Operation IDs (FourCC codes from AudioServerPlugIn.h)
private let kIOOperation_Thread: UInt32 = 0x74687264       // 'thrd' - Thread begin/end
private let kIOOperation_Cycle: UInt32 = 0x6379636C        // 'cycl' - IO cycle begin/end
private let kIOOperation_ReadInput: UInt32 = 0x72656164    // 'read' - Read from input device
private let kIOOperation_ConvertInput: UInt32 = 0x63696E70 // 'cinp' - Convert input format
private let kIOOperation_ProcessInput: UInt32 = 0x70696E70 // 'pinp' - Process input (DSP)
private let kIOOperation_ProcessOutput: UInt32 = 0x706F7574 // 'pout' - Process output (DSP)
private let kIOOperation_MixOutput: UInt32 = 0x6D69786F    // 'mixo' - Mix output streams
private let kIOOperation_ProcessMix: UInt32 = 0x706D6978   // 'pmix' - Process mixed output
private let kIOOperation_ConvertMix: UInt32 = 0x636D6978   // 'cmix' - Convert mix format
private let kIOOperation_WriteMix: UInt32 = 0x72697465     // 'rite' - Write mixed output

// MARK: - Supported Sample Rates

private let kSupportedSampleRates: [Float64] = [44100.0, 48000.0, 88200.0, 96000.0, 176400.0, 192000.0]
private let kDefaultChannelCount: UInt32 = 2
private let kMaxChannelCount: UInt32 = 32
private let kZeroTimeStampPeriod: UInt32 = 16_384

// MARK: - Driver State

private struct PendingDaemonConfig {
    let requestID: UInt64
    let sampleRate: UInt32
    let bufferFrames: UInt32
    let channelCount: UInt32
}

private struct PendingConfigurationAck: Equatable {
    let requestID: UInt64
    let sampleRate: UInt32
    let bufferFrames: UInt32
    let channelCount: UInt32
    let status: UInt32
    let errorCode: UInt32
}

private struct PendingHostConfig: Equatable {
    let sampleRate: UInt32
    let bufferFrames: UInt32
    let channelCount: UInt32
}

private struct ActiveDriverConfiguration: Equatable {
    let sampleRate: Float64
    let bufferFrames: UInt32
    let channelCount: UInt32

    var asPendingHostConfig: PendingHostConfig {
        PendingHostConfig(
            sampleRate: UInt32(sampleRate),
            bufferFrames: bufferFrames,
            channelCount: channelCount
        )
    }
}

final class DriverState {
    var host: AudioServerPlugInHostRef?
    var sampleRate: Float64 = 48000.0
    var bufferFrameSize: UInt32 = 512
    var channelCount: UInt32 = kDefaultChannelCount
    private var callbackChannelCount: UInt32 = kDefaultChannelCount

    @inline(__always)
    fileprivate func callbackChannelCountSnapshot() -> UInt32 {
        sotf_atomic_load_u32(&callbackChannelCount)
    }

    // Active IO clients. CoreAudio may overlap clients or deliver duplicate
    // StartIO/StopIO transitions while switching apps, so key this by clientID
    // instead of maintaining a blind refcount.
    private let ioClientLock = NSLock()
    private var activeIOClients = Set<UInt32>()

    var ioClientCount: Int32 {
        ioClientLock.lock()
        defer { ioClientLock.unlock() }
        return Int32(activeIOClients.count)
    }

    func startIOClient(_ clientID: UInt32) -> (wasIdle: Bool, inserted: Bool, count: Int) {
        ioClientLock.lock()
        defer { ioClientLock.unlock() }
        let wasIdle = activeIOClients.isEmpty
        let inserted = activeIOClients.insert(clientID).inserted
        return (wasIdle, inserted, activeIOClients.count)
    }

    func stopIOClient(_ clientID: UInt32) -> (wasActive: Bool, isIdle: Bool, count: Int) {
        ioClientLock.lock()
        defer { ioClientLock.unlock() }
        let wasActive = activeIOClients.remove(clientID) != nil
        return (wasActive, activeIOClients.isEmpty, activeIOClients.count)
    }

    func removeIOClient(_ clientID: UInt32) -> (wasActive: Bool, isIdle: Bool, count: Int) {
        stopIOClient(clientID)
    }

    // Timing
    let clock = DriverClock()

    // Audio buffers
    var inputRingBuffer: MultiChannelRingBuffer?
    var outputRingBuffer: MultiChannelRingBuffer?

    // Shared-memory mappings are double-buffered. CoreAudio callbacks pin one
    // generation with an atomic reader count while maintenance prepares and
    // publishes the other generation.
    private let sharedAudioSlots = [SharedAudioBuffer(), SharedAudioBuffer()]
    private var activeSharedAudioSlot: UInt32 = 0
    private var sharedAudioSlot0Readers: UInt64 = 0
    private var sharedAudioSlot1Readers: UInt64 = 0

    // A failed bounded lease returns this immutable, disconnected object.
    private let unavailableSharedAudio = SharedAudioBuffer()
    private var callbackSessionEnabled: UInt32 = 1
    private let sessionLock = NSLock()
    private var transportSessionPath = getSharedMemoryPath()
    private var requestedSessionPath: String?

    /// Control-path notification: stop admitting audio before retiring a session.
    func noticeConsoleSessionChange() {
        let path = getSharedMemoryPath()
        sessionLock.lock()
        defer { sessionLock.unlock() }
        if path != transportSessionPath {
            requestedSessionPath = path
            sotf_atomic_store_u32(&callbackSessionEnabled, 0)
        }
    }

    /// Maintenance owns reclamation, after all old callback leases have drained.
    @discardableResult
    func reconcileConsoleSession() -> Bool {
        noticeConsoleSessionChange()
        sessionLock.lock()
        defer { sessionLock.unlock() }
        guard let nextPath = requestedSessionPath else { return true }
        guard sotf_cipher_try_write(&sharedAudioSlot0Readers) else { return false }
        guard sotf_cipher_try_write(&sharedAudioSlot1Readers) else {
            sotf_cipher_end_write(&sharedAudioSlot0Readers)
            return false
        }
        defer {
            sotf_cipher_end_write(&sharedAudioSlot1Readers)
            sotf_cipher_end_write(&sharedAudioSlot0Readers)
        }
        for audio in sharedAudioSlots { audio.closeSharedMemory() }
        // Neither old PCM nor pending configuration belongs to the next user.
        inputRingBuffer?.reset()
        outputRingBuffer?.reset()
        volumeLock.lock()
        _volumeScalar = 1
        _outputMuted = false
        _publishedVolumeGeneration = 0
        volumeLock.unlock()
        clearPendingHostConfiguration()
        clearPendingDaemonConfig()
        configAckLock.lock()
        pendingConfigurationAck = nil
        configAckLock.unlock()
        EncryptionKeyManager.shared.reloadFromCurrentEnvironment()
        transportSessionPath = nextPath
        requestedSessionPath = nil
        _lastInitRetry = 0
        halLog("[MAINT] retired previous console audio session")
        return true
    }

    var sharedAudio: SharedAudioBuffer {
        sharedAudioSlots[Int(sotf_atomic_load_u32(&activeSharedAudioSlot))]
    }

    @inline(__always)
    func acquireSharedAudioForCallback() -> (buffer: SharedAudioBuffer, slot: UInt32) {
        for _ in 0..<3 {
            guard sotf_atomic_load_u32(&callbackSessionEnabled) != 0 else { break }
            let slot = sotf_atomic_load_u32(&activeSharedAudioSlot)
            let pinned = slot == 0 ? sotf_cipher_try_pin(&sharedAudioSlot0Readers)
                : sotf_cipher_try_pin(&sharedAudioSlot1Readers)
            guard pinned else { continue }
            if slot == sotf_atomic_load_u32(&activeSharedAudioSlot)
                && sotf_atomic_load_u32(&callbackSessionEnabled) != 0 {
                return (sharedAudioSlots[Int(slot)], slot)
            }
            finishSharedAudioCallback(slot: slot)
        }
        return (unavailableSharedAudio, UInt32.max)
    }

    @inline(__always)
    func finishSharedAudioCallback(slot: UInt32) {
        if slot == UInt32.max { return }
        if slot == 0 {
            _ = sotf_atomic_fetch_add_u64_previous(&sharedAudioSlot0Readers, UInt64.max)
        } else {
            _ = sotf_atomic_fetch_add_u64_previous(&sharedAudioSlot1Readers, UInt64.max)
        }
    }

    // Loopback mode (disabled in production so 3rd-party apps cannot record
    // system audio via CoreAudio ReadInput; enabled only in HAL unit tests).
    #if SOTF_HAL_TESTING
    var loopbackEnabled: Bool = true
    #else
    var loopbackEnabled: Bool = false
    #endif

    // Shared-memory/config maintenance. This runs on a private dispatch queue,
    // not from the CoreAudio IO callback.
    //
    // The daemon creates /tmp/sotf-{uid}/audio.shm on its first launch.
    // coreaudiod starts at boot (before the user logs in), so the initial
    // call to sharedAudio.initialize() can fail with ENOENT because the
    // directory doesn't exist yet. Without retry, isConnected stays false
    // forever and no audio reaches the daemon — user must killall coreaudiod
    // after the daemon comes up. This cooldown lets us retry at most once
    // per second without doing filesystem/mmap work on the audio thread.
    private var _lastInitRetry: Double = 0  // monotonic seconds
    private var maintenanceTickCount: UInt64 = 0
    private let maintenanceQueue = DispatchQueue(label: "org.spinorama.sotf-hal.maintenance")
    private var maintenanceTimer: DispatchSourceTimer?
    private let configurationLock = NSLock()
    private var pendingHostConfig: PendingHostConfig?
    private var hostConfigRequestSent = false
    private var hostConfigRequestID: UInt64 = 0
    private let pendingDaemonConfigLock = NSLock()
    private var pendingDaemonConfig: PendingDaemonConfig?
    private let configAckLock = NSLock()
    private var pendingConfigurationAck: PendingConfigurationAck?
    private let objectLifecycleLock = NSLock()
    private var deviceObjectCreated = false
    private var observedStreamObjects = Set<AudioObjectID>()
    private var observedControlObjects = Set<AudioObjectID>()

    // Output volume/mute advertised through the HAL controls. The shared
    // header is the transport to the daemon; this lock-guarded copy is what
    // CoreAudio property reads observe. `_publishedVolumeGeneration` is the
    // last shared-header generation this process wrote or adopted, so the
    // maintenance tick can tell daemon-originated changes from its own.
    private let volumeLock = NSLock()
    private var _volumeScalar: Float32 = 1.0
    private var _outputMuted = false
    private var _publishedVolumeGeneration: UInt32 = 0

    func outputVolume() -> (scalar: Float32, muted: Bool) {
        volumeLock.lock()
        defer { volumeLock.unlock() }
        return (_volumeScalar, _outputMuted)
    }

    /// Commit a HAL-originated volume change (media keys, sliders, Audio
    /// MIDI): update local state, publish to the daemon through shared
    /// memory, and notify CoreAudio listeners.
    func commitOutputVolume(scalar: Float32? = nil, muted: Bool? = nil) {
        volumeLock.lock()
        if let scalar { _volumeScalar = clampVolumeScalar(scalar) }
        if let muted { _outputMuted = muted }
        let lease = acquireSharedAudioForCallback()
        let published = lease.buffer.patchOutputVolume(scalarBits: scalar.map { clampVolumeScalar($0).bitPattern }, muted: muted)
        finishSharedAudioCallback(slot: lease.slot)
        if let published {
            _volumeScalar = Float32(bitPattern: published.scalarBits)
            _outputMuted = published.muted
            _publishedVolumeGeneration = published.generation
        }
        let current = (_volumeScalar, _outputMuted)
        let generation = published?.generation ?? 0
        volumeLock.unlock()
        notifyVolumePropertiesChanged()
        halLog("[VOLUME] scalar=\(current.0) muted=\(current.1) generation=\(generation)")
    }

    /// Adopt a daemon-published volume from shared memory. Called from the
    /// maintenance tick and once at initialize; notifies CoreAudio when the
    /// local state actually changed so the OSD and sliders track IPC
    /// `set_volume` changes.
    func syncVolumeFromSharedMemory() {
        volumeLock.lock()
        let lease = acquireSharedAudioForCallback()
        let shared = lease.buffer.outputVolume()
        finishSharedAudioCallback(slot: lease.slot)

        guard shared.generation != 0 else { volumeLock.unlock(); return }
        let changed = shared.generation != _publishedVolumeGeneration
        if changed {
            _volumeScalar = clampVolumeScalar(Float32(bitPattern: shared.scalarBits))
            _outputMuted = shared.muted
            _publishedVolumeGeneration = shared.generation
        }
        let current = (_volumeScalar, _outputMuted)
        volumeLock.unlock()

        if changed {
            notifyVolumePropertiesChanged()
            halLog("[VOLUME] adopted daemon volume scalar=\(current.0) muted=\(current.1) generation=\(shared.generation)")
        }
    }

    private func notifyVolumePropertiesChanged() {
        notifyPropertyChanged(objectID: kDeviceObjectID, selector: kSelector_VolumeScalar, scope: kScope_Output)
        notifyPropertyChanged(objectID: kDeviceObjectID, selector: kSelector_VolumeDecibels, scope: kScope_Output)
        notifyPropertyChanged(objectID: kDeviceObjectID, selector: kSelector_Mute, scope: kScope_Output)
        notifyPropertyChanged(objectID: kVolumeControlObjectID, selector: kSelector_LevelScalarValue)
        notifyPropertyChanged(objectID: kVolumeControlObjectID, selector: kSelector_LevelDecibelValue)
        notifyPropertyChanged(objectID: kMuteControlObjectID, selector: kSelector_BooleanValue)
    }

    /// Restore cached volume before publishing a fresh daemon mapping.
    /// This control-thread lock also serializes media-key updates with slot publication.
    func initializeSharedAudio(
        _ audio: SharedAudioBuffer, sampleRate: UInt32, bufferFrames: UInt32,
        channelCount: UInt32, publish: (Bool) -> Void = { _ in }
    ) -> Bool {
        volumeLock.lock()
        defer { volumeLock.unlock() }
        let initialized = audio.initialize(
            sampleRate: sampleRate, bufferFrames: bufferFrames, channelCount: channelCount,
            initialVolumeScalar: _volumeScalar, initialMuted: _outputMuted
        )
        if initialized {
            let volume = audio.outputVolume()
            _volumeScalar = Float32(bitPattern: volume.scalarBits)
            _outputMuted = volume.muted
            _publishedVolumeGeneration = volume.generation
        }
        publish(initialized)
        return initialized
    }

    func startMaintenanceTasks() {
        maintenanceQueue.async { [self] in
            if self.maintenanceTimer != nil {
                return
            }

            let timer = DispatchSource.makeTimerSource(queue: self.maintenanceQueue)
            timer.schedule(deadline: .now(), repeating: .milliseconds(100), leeway: .milliseconds(25))
            timer.setEventHandler { [weak self] in
                self?.runMaintenanceTick()
            }
            self.maintenanceTimer = timer
            timer.resume()
            halLog("[MAINT] started shared-memory maintenance timer")
        }
    }

    /// Only the maintenance queue prepares mappings. Callbacks can keep using
    /// the active slot (including local loopback) while the daemon reconnects.
    /// Returns true when configuration processing should wait for the next tick.
    @discardableResult
    func maintainSharedAudioMapping() -> Bool {
        let activeSlot = sotf_atomic_load_u32(&activeSharedAudioSlot)
        let activeAudio = sharedAudioSlots[Int(activeSlot)]
        let wasConnected = activeAudio.isConnected
        if wasConnected && activeAudio.backingFileIsCurrent() { return false }
        let now = ProcessInfo.processInfo.systemUptime
        if !wasConnected && now - _lastInitRetry < 1.0 { return true }

        let replacementSlot: UInt32 = activeSlot == 0 ? 1 : 0
        let acquired = replacementSlot == 0 ? sotf_cipher_try_write(&sharedAudioSlot0Readers)
            : sotf_cipher_try_write(&sharedAudioSlot1Readers)
        guard acquired else { return true }
        if !wasConnected { _lastInitRetry = now }
        let replacement = sharedAudioSlots[Int(replacementSlot)]
        replacement.closeSharedMemory()
        let configuration = activeConfiguration()
        let connected = initializeSharedAudio(replacement,
            sampleRate: UInt32(configuration.sampleRate),
            bufferFrames: configuration.bufferFrames,
            channelCount: configuration.channelCount
        ) { initialized in
            // Release the writer before making this slot visible to callbacks.
            if replacementSlot == 0 { sotf_cipher_end_write(&sharedAudioSlot0Readers) }
            else { sotf_cipher_end_write(&sharedAudioSlot1Readers) }
            if wasConnected || initialized {
                // Retire an orphan even if the daemon hasn't recreated its file.
                sotf_atomic_store_u32(&activeSharedAudioSlot, replacementSlot)
            }
        }
        if connected {
            sessionLock.lock()
            if requestedSessionPath == nil { sotf_atomic_store_u32(&callbackSessionEnabled, 1) }
            sessionLock.unlock()
            halLog("[MAINT] attached shared-memory mapping in slot \(replacementSlot)")
        } else if wasConnected {
            halLog("[MAINT] retired orphaned shared-memory mapping")
        }
        return true
    }

    private func runMaintenanceTick() {
        if isDisposed {
            maintenanceTimer?.cancel()
            maintenanceTimer = nil
            return
        }

        let tick = maintenanceTickCount
        maintenanceTickCount &+= 1
        // Throttle SCDynamicStoreCopyConsoleUser Mach IPC and key-file stat
        // syscalls to 1 Hz in steady state (always run immediately on tick 0).
        let shouldPollSlowResources = (tick % 10) == 0

        if shouldPollSlowResources {
            guard reconcileConsoleSession() else { return }

            // Key discovery and reload perform filesystem I/O and must stay off the
            // CoreAudio callback. Cipher publication pins readers to immutable slots;
            // replacement and final reclamation remain on this maintenance queue.
            _ = EncryptionKeyManager.shared.checkAndReload()
        }

        if maintainSharedAudioMapping() {
            return
        }
        let lease = acquireSharedAudioForCallback()
        let sharedAudio = lease.buffer
        defer { finishSharedAudioCallback(slot: lease.slot) }

        if sharedAudio.isConnected {
            sharedAudio.setActive(isRunning)
            flushConfigurationAcknowledgement(sharedAudio: sharedAudio)
            publishPendingHostConfigurationIfNeeded()
            handleHostConfigAcknowledgementIfNeeded()
            handleDaemonConfigRequestIfNeeded()
            syncVolumeFromSharedMemory()
        }
    }

    fileprivate func activeConfiguration() -> ActiveDriverConfiguration {
        configurationLock.lock()
        defer { configurationLock.unlock() }
        return ActiveDriverConfiguration(
            sampleRate: sampleRate,
            bufferFrames: bufferFrameSize,
            channelCount: channelCount
        )
    }

    private func pendingHostConfiguration() -> (PendingHostConfig, Bool, UInt64)? {
        configurationLock.lock()
        defer { configurationLock.unlock() }
        guard let pendingHostConfig else { return nil }
        return (pendingHostConfig, hostConfigRequestSent, hostConfigRequestID)
    }

    private func clearPendingHostConfiguration(expectedID: UInt64? = nil) {
        configurationLock.lock()
        if let expectedID, hostConfigRequestID != expectedID { configurationLock.unlock(); return }
        pendingHostConfig = nil
        hostConfigRequestSent = false
        hostConfigRequestID = 0
        configurationLock.unlock()
    }

    private func publishPendingHostConfigurationIfNeeded() {
        let lease = acquireSharedAudioForCallback()
        let sharedAudio = lease.buffer
        defer { finishSharedAudioCallback(slot: lease.slot) }

        guard let (pending, requestSent, _) = pendingHostConfiguration(), !requestSent else {
            return
        }

        // A daemon-originated transition owns the shared header until its
        // CoreAudio callback completes. Do not overwrite that request with a
        // host-originated one while it is still pending.
        guard let snapshot = sharedAudio.configurationSnapshot() else { return }
        if snapshot.pending && snapshot.source == 2 {
            return
        }

        guard let requestID = sharedAudio.requestConfigChangeWithID(
            sampleRate: pending.sampleRate,
            bufferFrames: pending.bufferFrames,
            channelCount: pending.channelCount
        ) else {
            return
        }

        configurationLock.lock()
        if self.pendingHostConfig == pending {
            hostConfigRequestSent = true
            hostConfigRequestID = requestID
        }
        configurationLock.unlock()
    }

    private func handleHostConfigAcknowledgementIfNeeded() {
        let lease = acquireSharedAudioForCallback()
        let sharedAudio = lease.buffer
        defer { finishSharedAudioCallback(slot: lease.slot) }

        guard let (_, requestSent, requestID) = pendingHostConfiguration(), requestSent else {
            return
        }
        guard let snapshot = sharedAudio.configurationSnapshot() else { return }
        if snapshot.requestID != requestID || snapshot.source != 1 {
            clearPendingHostConfiguration(expectedID: requestID)
            return
        }
        guard snapshot.status != 0 else { return }
        guard snapshot.status == 1 || snapshot.status == 2 else {
            halLog("[CONFIG] HAL configuration rejected: status=\(snapshot.status), error=\(snapshot.errorCode)")
            clearPendingHostConfiguration(expectedID: requestID)
            return
        }
        let actualSampleRate = snapshot.actualSampleRate
        let actualBufferFrames = snapshot.actualBufferFrames
        let actualChannelCount = snapshot.actualChannelCount
        guard kSupportedSampleRates.contains(Float64(actualSampleRate)),
              actualBufferFrames >= 64, actualBufferFrames <= 4096,
              actualChannelCount >= 1, actualChannelCount <= kMaxChannelCount else {
            clearPendingHostConfiguration(expectedID: requestID)
            return
        }
        let negotiated = PendingHostConfig(sampleRate: actualSampleRate, bufferFrames: actualBufferFrames,
                                           channelCount: actualChannelCount)

        guard sharedAudio.applyActiveConfiguration(
            sampleRate: negotiated.sampleRate,
            bufferFrames: negotiated.bufferFrames,
            channelCount: negotiated.channelCount
        ) else {
            // Keep the old CoreAudio state and retry only after a fresh host
            // request. The daemon has already observed its acknowledgement;
            // publishing an error here makes the local failure visible to
            // status readers without pretending the new geometry is active.
            _ = publishConfigurationAcknowledgement(sharedAudio: sharedAudio, requestID: requestID, actualSampleRate: UInt32(sampleRate),
                actualBufferFrames: bufferFrameSize, actualChannelCount: channelCount, status: 3, errorCode: 4)
            halLog("[CONFIG] HAL configuration acknowledged but could not be applied locally")
            clearPendingHostConfiguration(expectedID: requestID)
            return
        }

        commitActiveConfiguration(
            ActiveDriverConfiguration(
                sampleRate: Float64(negotiated.sampleRate),
                bufferFrames: negotiated.bufferFrames,
                channelCount: negotiated.channelCount
            )
        )
        clearPendingHostConfiguration(expectedID: requestID)
        halLog("[CONFIG] Applied acknowledged HAL configuration: \(negotiated.sampleRate)Hz, \(negotiated.bufferFrames) frames, \(negotiated.channelCount) channels")
        notifyConfigurationPropertiesChanged()
    }

    fileprivate func stageHostConfiguration(
        sampleRate requestedSampleRate: UInt32? = nil,
        bufferFrames requestedBufferFrames: UInt32? = nil,
        channelCount requestedChannelCount: UInt32? = nil
    ) -> Bool {
        configurationLock.lock()
        let active = ActiveDriverConfiguration(
            sampleRate: sampleRate,
            bufferFrames: bufferFrameSize,
            channelCount: channelCount
        )
        let base = pendingHostConfig ?? active.asPendingHostConfig
        let candidate = PendingHostConfig(
            sampleRate: requestedSampleRate ?? base.sampleRate,
            bufferFrames: requestedBufferFrames ?? base.bufferFrames,
            channelCount: requestedChannelCount ?? base.channelCount
        )
        if pendingHostConfig == nil, candidate == active.asPendingHostConfig {
            configurationLock.unlock()
            return true
        }
        pendingHostConfig = candidate
        hostConfigRequestSent = false
        hostConfigRequestID = 0
        configurationLock.unlock()

        publishPendingHostConfigurationIfNeeded()
        return true
    }

    private func commitActiveConfiguration(_ configuration: ActiveDriverConfiguration) {
        configurationLock.lock()
        sampleRate = configuration.sampleRate
        bufferFrameSize = configuration.bufferFrames
        channelCount = configuration.channelCount
        configurationLock.unlock()

        clock.setSampleRate(configuration.sampleRate)
        resetBuffers(for: configuration)
        sotf_atomic_store_u32(&callbackChannelCount, configuration.channelCount)
    }

    private func notifyConfigurationPropertiesChanged() {
        notifyPropertyChanged(objectID: kDeviceObjectID, selector: kSelector_NominalSampleRate)
        notifyPropertyChanged(objectID: kDeviceObjectID, selector: kSelector_BufferFrameSize)
        for scope in [kScope_Input, kScope_Output] {
            notifyPropertyChanged(objectID: kDeviceObjectID, selector: kSelector_StreamConfig, scope: scope)
            notifyPropertyChanged(objectID: kDeviceObjectID, selector: kSelector_PreferredLayout, scope: scope)
        }
        for stream in [kInputStreamObjectID, kOutputStreamObjectID] {
            notifyPropertyChanged(objectID: stream, selector: kSelector_VirtualFormat)
            notifyPropertyChanged(objectID: stream, selector: kSelector_AvailableVirtualFmts)
            notifyPropertyChanged(objectID: stream, selector: kSelector_PhysicalFormat)
            notifyPropertyChanged(objectID: stream, selector: kSelector_AvailablePhysicalFmts)
        }
    }

    /// Retain a resolved configuration until the bounded shared gate permits publication.
    @discardableResult
    func publishConfigurationAcknowledgement(sharedAudio: SharedAudioBuffer, requestID: UInt64,
        actualSampleRate: UInt32, actualBufferFrames: UInt32, actualChannelCount: UInt32,
        status: UInt32, errorCode: UInt32) -> Bool {
        configAckLock.lock()
        defer { configAckLock.unlock() }
        let published = sharedAudio.acknowledgeConfigChange(requestID: requestID,
            actualSampleRate: actualSampleRate, actualBufferFrames: actualBufferFrames,
            actualChannelCount: actualChannelCount, status: status, errorCode: errorCode)
        if published {
            pendingConfigurationAck = nil
        } else if sharedAudio.configurationSnapshot().map({ $0.requestID == requestID }) ?? true {
            pendingConfigurationAck = PendingConfigurationAck(requestID: requestID, sampleRate: actualSampleRate,
                bufferFrames: actualBufferFrames, channelCount: actualChannelCount, status: status, errorCode: errorCode)
        }
        return published
    }

    func flushConfigurationAcknowledgement(sharedAudio: SharedAudioBuffer) {
        configAckLock.lock()
        defer { configAckLock.unlock() }
        guard let pending = pendingConfigurationAck else { return }
        if sharedAudio.acknowledgeConfigChange(requestID: pending.requestID, actualSampleRate: pending.sampleRate,
            actualBufferFrames: pending.bufferFrames, actualChannelCount: pending.channelCount,
            status: pending.status, errorCode: pending.errorCode)
            || sharedAudio.configurationSnapshot().map({ $0.requestID != pending.requestID }) == true {
            pendingConfigurationAck = nil
        }
    }

    private func handleDaemonConfigRequestIfNeeded() {
        let lease = acquireSharedAudioForCallback()
        let sharedAudio = lease.buffer
        defer { finishSharedAudioCallback(slot: lease.slot) }

        guard let snapshot = sharedAudio.configurationSnapshot(), snapshot.pending, snapshot.source == 2 else { return }
        let requestID = snapshot.requestID
        let requestedRate = snapshot.sampleRate
        let requestedFrames = snapshot.bufferFrames
        let requestedChannels = snapshot.channelCount

        guard kSupportedSampleRates.contains(Float64(requestedRate)),
              requestedFrames >= 64 && requestedFrames <= 4096,
              requestedChannels >= 1 && requestedChannels <= kMaxChannelCount else {
            halLog("[CONFIG] Rejected daemon config request: \(requestedRate)Hz, \(requestedFrames) frames, \(requestedChannels) channels")
            publishConfigurationAcknowledgement(sharedAudio: sharedAudio,
                requestID: requestID,
                actualSampleRate: UInt32(sampleRate),
                actualBufferFrames: bufferFrameSize,
                actualChannelCount: channelCount,
                status: 3,
                errorCode: 1
            )
            return
        }

        requestDaemonConfigChange(requestID: requestID, sampleRate: requestedRate, bufferFrames: requestedFrames, channelCount: requestedChannels)
    }

    private func requestDaemonConfigChange(requestID: UInt64, sampleRate requestedRate: UInt32, bufferFrames requestedFrames: UInt32, channelCount requestedChannels: UInt32) {
        let lease = acquireSharedAudioForCallback()
        let sharedAudio = lease.buffer
        defer { finishSharedAudioCallback(slot: lease.slot) }

        pendingDaemonConfigLock.lock()
        if let pending = pendingDaemonConfig {
            let sameRequest = pending.requestID == requestID
            pendingDaemonConfigLock.unlock()
            if !sameRequest {
                halLog("[CONFIG] Ignoring daemon config request while another change is pending: \(requestedRate)Hz, \(requestedFrames) frames, \(requestedChannels) channels")
            }
            return
        }
        pendingDaemonConfig = PendingDaemonConfig(requestID: requestID, sampleRate: requestedRate, bufferFrames: requestedFrames, channelCount: requestedChannels)
        pendingDaemonConfigLock.unlock()

        guard let host = host else {
            clearPendingDaemonConfig()
            publishConfigurationAcknowledgement(sharedAudio: sharedAudio,
                requestID: requestID,
                actualSampleRate: UInt32(sampleRate),
                actualBufferFrames: bufferFrameSize,
                actualChannelCount: channelCount,
                status: 3,
                errorCode: 2
            )
            halLog("[CONFIG] Cannot request CoreAudio configuration change: missing host")
            return
        }

        let status = host.pointee.RequestDeviceConfigurationChange(
            host,
            kDeviceObjectID,
            requestID,
            nil
        )
        if status != noErr {
            clearPendingDaemonConfig()
            publishConfigurationAcknowledgement(sharedAudio: sharedAudio,
                requestID: requestID,
                actualSampleRate: UInt32(sampleRate),
                actualBufferFrames: bufferFrameSize,
                actualChannelCount: channelCount,
                status: 3,
                errorCode: UInt32(bitPattern: status)
            )
            halLog("[CONFIG] CoreAudio configuration change request failed: \(status)")
            return
        }

        halLog("[CONFIG] Requested CoreAudio config change: \(requestedRate)Hz, \(requestedFrames) frames, \(requestedChannels) channels")
    }

    private func clearPendingDaemonConfig() {
        pendingDaemonConfigLock.lock()
        pendingDaemonConfig = nil
        pendingDaemonConfigLock.unlock()
    }

    func performPendingDaemonConfigChange(requestID: UInt64) -> Bool {
        let lease = acquireSharedAudioForCallback()
        let sharedAudio = lease.buffer
        defer { finishSharedAudioCallback(slot: lease.slot) }

        pendingDaemonConfigLock.lock()
        guard let pending = pendingDaemonConfig, pending.requestID == requestID else {
            pendingDaemonConfigLock.unlock()
            return false
        }
        pendingDaemonConfig = nil
        pendingDaemonConfigLock.unlock()

        guard sharedAudio.configurationSnapshot()?.requestID == requestID else { return false }
        let configuration = ActiveDriverConfiguration(
            sampleRate: Float64(pending.sampleRate),
            bufferFrames: pending.bufferFrames,
            channelCount: pending.channelCount
        )
        guard sharedAudio.applyActiveConfiguration(
            sampleRate: pending.sampleRate,
            bufferFrames: pending.bufferFrames,
            channelCount: pending.channelCount
        ) else {
            let active = activeConfiguration()
            publishConfigurationAcknowledgement(sharedAudio: sharedAudio,
                requestID: requestID,
                actualSampleRate: UInt32(active.sampleRate),
                actualBufferFrames: active.bufferFrames,
                actualChannelCount: active.channelCount,
                status: 3,
                errorCode: 4
            )
            halLog("[CONFIG] Failed to apply daemon configuration; active state retained")
            return false
        }

        commitActiveConfiguration(configuration)
        publishConfigurationAcknowledgement(sharedAudio: sharedAudio,
                requestID: requestID,
            actualSampleRate: pending.sampleRate,
            actualBufferFrames: pending.bufferFrames,
            actualChannelCount: pending.channelCount,
            status: 1,
            errorCode: 0
        )
        halLog("[CONFIG] Applied daemon config: \(pending.sampleRate)Hz, \(pending.bufferFrames) frames, \(pending.channelCount) channels")

        notifyConfigurationPropertiesChanged()
        return true
    }

    func resetObjectLifecycle() {
        objectLifecycleLock.lock()
        deviceObjectCreated = false
        observedStreamObjects.removeAll()
        observedControlObjects.removeAll()
        objectLifecycleLock.unlock()
        isDisposed = false
    }

    func markDeviceCreated(_ objectID: AudioObjectID) {
        guard objectID == kDeviceObjectID else { return }
        objectLifecycleLock.lock()
        deviceObjectCreated = true
        observedStreamObjects.removeAll()
        observedControlObjects.removeAll()
        objectLifecycleLock.unlock()
        isDisposed = false
    }

    func markDeviceDestroyed(_ objectID: AudioObjectID) {
        guard objectID == kDeviceObjectID else { return }
        objectLifecycleLock.lock()
        deviceObjectCreated = false
        observedStreamObjects.removeAll()
        observedControlObjects.removeAll()
        objectLifecycleLock.unlock()
        isDisposed = true
    }

    func noteObjectAccess(_ objectID: AudioObjectID) {
        switch objectID {
        case kOutputStreamObjectID, kInputStreamObjectID:
            objectLifecycleLock.lock()
            if deviceObjectCreated {
                observedStreamObjects.insert(objectID)
            }
            objectLifecycleLock.unlock()
        case kVolumeControlObjectID, kMuteControlObjectID:
            objectLifecycleLock.lock()
            if deviceObjectCreated {
                observedControlObjects.insert(objectID)
            }
            objectLifecycleLock.unlock()
        default:
            return
        }
    }

    func canNotifyPropertyChange(objectID: AudioObjectID) -> Bool {
        objectLifecycleLock.lock()
        defer { objectLifecycleLock.unlock() }

        switch objectID {
        case kPlugInObjectID:
            return host != nil
        case kDeviceObjectID:
            return host != nil && deviceObjectCreated
        case kInputStreamObjectID, kOutputStreamObjectID:
            return host != nil && deviceObjectCreated && observedStreamObjects.contains(objectID)
        case kVolumeControlObjectID, kMuteControlObjectID:
            return host != nil && deviceObjectCreated && observedControlObjects.contains(objectID)
        default:
            return false
        }
    }

    func abortPendingDaemonConfigChange(requestID: UInt64) {
        let lease = acquireSharedAudioForCallback()
        let sharedAudio = lease.buffer
        defer { finishSharedAudioCallback(slot: lease.slot) }

        pendingDaemonConfigLock.lock()
        guard pendingDaemonConfig?.requestID == requestID else { pendingDaemonConfigLock.unlock(); return }
        pendingDaemonConfig = nil
        pendingDaemonConfigLock.unlock()
        publishConfigurationAcknowledgement(sharedAudio: sharedAudio,
            requestID: requestID,
            actualSampleRate: UInt32(sampleRate),
            actualBufferFrames: bufferFrameSize,
            actualChannelCount: channelCount,
            status: 3,
            errorCode: 3
        )
        halLog("[CONFIG] CoreAudio aborted daemon config change")
    }

    // Flag to indicate driver is being disposed (prevents race conditions in StartIO)
    private var _isDisposed: Int32 = 0
    var isDisposed: Bool {
        get { OSAtomicAdd32(0, &_isDisposed) != 0 }
        set { OSAtomicCompareAndSwap32(_isDisposed, newValue ? 1 : 0, &_isDisposed) }
    }

    static let shared = DriverState()
    init() {
        // Initialize ring buffers
        resetBuffers()
    }

    func resetBuffers() {
        resetBuffers(for: activeConfiguration())
    }

    private func resetBuffers(for configuration: ActiveDriverConfiguration) {
        let capacity = Int(configuration.bufferFrames) * 16  // 16 buffers worth
        inputRingBuffer = MultiChannelRingBuffer(
            channelCount: Int(configuration.channelCount),
            framesCapacity: capacity
        )
        outputRingBuffer = MultiChannelRingBuffer(
            channelCount: Int(configuration.channelCount),
            framesCapacity: capacity
        )
    }

    var isRunning: Bool {
        return ioClientCount > 0
    }
}

// MARK: - Helper Functions

private func createCFString(_ string: String) -> Unmanaged<CFString> {
    return Unmanaged.passRetained(string as CFString)
}

private func getObjectType(_ objectID: AudioObjectID) -> String {
    switch objectID {
    case kPlugInObjectID: return "plugin"
    case kDeviceObjectID: return "device"
    case kInputStreamObjectID: return "input_stream"
    case kOutputStreamObjectID: return "output_stream"
    case kVolumeControlObjectID: return "volume_control"
    case kMuteControlObjectID: return "mute_control"
    default: return "unknown(\(objectID))"
    }
}

private func scopeMatches(_ queryScope: UInt32, _ targetScope: UInt32) -> Bool {
    return queryScope == kScope_Wildcard || queryScope == targetScope || queryScope == kScope_Global
}

private func streamObjects(scope: UInt32) -> [AudioObjectID] {
    var streams: [AudioObjectID] = []
    #if SOTF_HAL_TESTING
    if scopeMatches(scope, kScope_Input) { streams.append(kInputStreamObjectID) }
    #endif
    if scopeMatches(scope, kScope_Output) { streams.append(kOutputStreamObjectID) }
    return streams
}

/// The class filter of an 'ownd' query: the qualifier data holds an
/// AudioClassID, or 0 here when the caller asked for every owned object.
private func qualifierClassID(size: UInt32, data: UnsafeRawPointer?) -> UInt32 {
    guard size >= UInt32(MemoryLayout<UInt32>.size), let data else { return 0 }
    return data.load(as: UInt32.self)
}

/// Owned objects matching a scope and class filter. A filter matches when
/// it is absent/wildcard or appears in the object's class ancestry, which
/// is how coreaudiod discovers the volume control among the device's
/// owned objects (asking for 'actl' or 'levl', not our concrete 'vlme').
private func ownedObjects(for objectID: AudioObjectID, scope: UInt32, qualifierClass: UInt32) -> [AudioObjectID] {
    func matches(_ ancestry: [UInt32]) -> Bool {
        qualifierClass == 0 || qualifierClass == kClassID_Wildcard || ancestry.contains(qualifierClass)
    }
    switch objectID {
    case kPlugInObjectID:
        return matches([kClassID_Device, kClassID_Object]) ? [kDeviceObjectID] : []
    case kDeviceObjectID:
        var result: [AudioObjectID] = []
        if matches([kClassID_Stream, kClassID_Object]) {
            result.append(contentsOf: streamObjects(scope: scope))
        }
        guard scopeMatches(scope, kScope_Output) else { return result }
        if matches([kClassID_VolumeControl, kClassID_LevelControl, kClassID_Control, kClassID_Object]) {
            result.append(kVolumeControlObjectID)
        }
        if matches([kClassID_MuteControl, kClassID_BooleanControl, kClassID_Control, kClassID_Object]) {
            result.append(kMuteControlObjectID)
        }
        return result
    default:
        return []
    }
}

// MARK: - Driver Callbacks

private func driverInitialize(
    _ driver: AudioServerPlugInDriverRef,
    _ host: AudioServerPlugInHostRef
) -> OSStatus {
    halLog("Initialize called - VERSION 2026-02-01-A")
    let state = DriverState.shared
    state.host = host
    state.resetObjectLifecycle()
    let configuration = state.activeConfiguration()

    // Initialize shared memory for Rust engine communication
    halLog("Initializing SharedMemory: sampleRate=\(configuration.sampleRate), bufferFrames=\(configuration.bufferFrames), channels=\(configuration.channelCount)")

    let success = state.initializeSharedAudio(state.sharedAudio,
        sampleRate: UInt32(configuration.sampleRate),
        bufferFrames: configuration.bufferFrames,
        channelCount: configuration.channelCount
    )

    if success {
        halLog("Shared memory initialized successfully")
        halLog("SharedMemory state after init: \(state.sharedAudio.connectionStateDebug)")
        state.syncVolumeFromSharedMemory()
    } else {
        halLog("ERROR: Shared memory init failed, using loopback mode only")
    }

    state.startMaintenanceTasks()
    halLog("Initialize complete - isConnected=\(state.sharedAudio.isConnected), engineReady=\(state.sharedAudio.engineReady)")
    return noErr
}

private func driverCreateDevice(
    _ driver: AudioServerPlugInDriverRef,
    _ description: CFDictionary,
    _ clientInfo: UnsafePointer<AudioServerPlugInClientInfo>,
    _ deviceObjectID: UnsafeMutablePointer<AudioObjectID>
) -> OSStatus {
    halLog("CreateDevice called")
    deviceObjectID.pointee = kDeviceObjectID
    DriverState.shared.markDeviceCreated(kDeviceObjectID)
    return noErr
}

private func driverDestroyDevice(_ driver: AudioServerPlugInDriverRef, _ deviceObjectID: AudioObjectID) -> OSStatus {
    halLog("DestroyDevice: \(deviceObjectID)")
    DriverState.shared.markDeviceDestroyed(deviceObjectID)
    return noErr
}

private func driverAddDeviceClient(_ driver: AudioServerPlugInDriverRef, _ deviceObjectID: AudioObjectID, _ clientInfo: UnsafePointer<AudioServerPlugInClientInfo>) -> OSStatus {
    let info = clientInfo.pointee
    DriverState.shared.noticeConsoleSessionChange()
    halLog("AddDeviceClient: device=\(deviceObjectID) client=\(info.mClientID) pid=\(info.mProcessID)")
    return noErr
}

private func driverRemoveDeviceClient(_ driver: AudioServerPlugInDriverRef, _ deviceObjectID: AudioObjectID, _ clientInfo: UnsafePointer<AudioServerPlugInClientInfo>) -> OSStatus {
    let info = clientInfo.pointee
    let state = DriverState.shared
    let lease = state.acquireSharedAudioForCallback()
    let sharedAudio = lease.buffer
    defer { state.finishSharedAudioCallback(slot: lease.slot) }
    let result = state.removeIOClient(info.mClientID)
    halLog("RemoveDeviceClient: device=\(deviceObjectID) client=\(info.mClientID) pid=\(info.mProcessID) wasActive=\(result.wasActive) activeClients=\(result.count)")

    if result.wasActive && result.isIdle {
        state.clock.stop()
        sharedAudio.setActive(false)
        halLog("IO stopped after client removal")
    }

    return noErr
}

private func driverPerformDeviceConfigurationChange(_ driver: AudioServerPlugInDriverRef, _ deviceObjectID: AudioObjectID, _ changeAction: UInt64, _ changeInfo: UnsafeMutableRawPointer?) -> OSStatus {
    halLog("PerformDeviceConfigurationChange: device=\(deviceObjectID) action=\(changeAction)")
    if deviceObjectID == kDeviceObjectID {
        if !DriverState.shared.performPendingDaemonConfigChange(requestID: changeAction) {
            halLog("[CONFIG] PerformDeviceConfigurationChange had no pending daemon config")
        }
    }
    return noErr
}

private func driverAbortDeviceConfigurationChange(_ driver: AudioServerPlugInDriverRef, _ deviceObjectID: AudioObjectID, _ changeAction: UInt64, _ changeInfo: UnsafeMutableRawPointer?) -> OSStatus {
    halLog("AbortDeviceConfigurationChange: device=\(deviceObjectID)")
    if deviceObjectID == kDeviceObjectID {
        DriverState.shared.abortPendingDaemonConfigChange(requestID: changeAction)
    }
    return noErr
}

// MARK: - HasProperty

private func driverHasProperty(_ driver: AudioServerPlugInDriverRef, _ objectID: AudioObjectID, _ clientPID: pid_t, _ address: UnsafePointer<AudioObjectPropertyAddress>) -> DarwinBoolean {
    let sel = address.pointee.mSelector
    let scope = address.pointee.mScope
    DriverState.shared.noteObjectAccess(objectID)

    // Common properties for all objects
    let commonProps: Set<UInt32> = [
        kSelector_Creator, kSelector_ListenerAdded, kSelector_ListenerRemoved,
        kSelector_BaseClass, kSelector_Class, kSelector_Owner,
        kSelector_Name, kSelector_Manufacturer, kSelector_OwnedObjects
    ]

    let result: Bool
    switch objectID {
    case kPlugInObjectID:
        let pluginProps: Set<UInt32> = [
            kSelector_DeviceList, kSelector_ResourceBundle, kSelector_BundleID,
            kSelector_TranslateUID, kSelector_BoxList, kSelector_CustomPropertyInfo
        ]
        result = commonProps.contains(sel) || pluginProps.contains(sel)

    case kDeviceObjectID:
        let deviceProps: Set<UInt32> = [
            kSelector_DeviceUID, kSelector_ModelUID, kSelector_TransportType,
            kSelector_RelatedDevices, kSelector_ClockDomain, kSelector_DeviceIsAlive,
            kSelector_DeviceIsRunning, kSelector_CanBeDefault, kSelector_CanBeSystemDefault,
            kSelector_Latency, kSelector_Streams, kSelector_SafetyOffset,
            kSelector_NominalSampleRate, kSelector_AvailableSampleRates, kSelector_Icon,
            kSelector_IsHidden, kSelector_PreferredStereo, kSelector_PreferredLayout,
            kSelector_ZeroTimePeriod, kSelector_ClockAlgorithm, kSelector_ClockIsStable,
            kSelector_BufferFrameSize, kSelector_BufferSizeRange, kSelector_StreamConfig,
            kSelector_ControlList, kSelector_ConfigApp, kSelector_Identify,
            kSelector_VolumeScalar, kSelector_VolumeDecibels, kSelector_VolumeRangeDecibels,
            kSelector_VolumeScalarToDecibels, kSelector_VolumeDecibelsToScalar, kSelector_Mute
        ]
        result = commonProps.contains(sel) || deviceProps.contains(sel)

    case kInputStreamObjectID, kOutputStreamObjectID:
        let streamProps: Set<UInt32> = [
            kSelector_StreamIsActive, kSelector_StreamDirection, kSelector_TerminalType,
            kSelector_StartingChannel, kSelector_Latency, kSelector_VirtualFormat,
            kSelector_AvailableVirtualFmts, kSelector_PhysicalFormat, kSelector_AvailablePhysicalFmts
        ]
        result = commonProps.contains(sel) || streamProps.contains(sel)

    case kVolumeControlObjectID:
        let volumeProps: Set<UInt32> = [
            kSelector_ControlScope, kSelector_ControlElement,
            kSelector_LevelScalarValue, kSelector_LevelDecibelValue,
            kSelector_LevelDecibelRange, kSelector_LevelScalarToDecibels,
            kSelector_LevelDecibelsToScalar
        ]
        result = commonProps.contains(sel) || volumeProps.contains(sel)

    case kMuteControlObjectID:
        let muteProps: Set<UInt32> = [
            kSelector_ControlScope, kSelector_ControlElement, kSelector_BooleanValue
        ]
        result = commonProps.contains(sel) || muteProps.contains(sel)

    default:
        result = false
    }

    halDebugLog("[PROBE] HasProp sel='\(fourCC(sel))' scope=\(scopeName(scope)) obj=\(getObjectType(objectID)) pid=\(clientPID) -> \(result)")
    return DarwinBoolean(result)
}

// MARK: - IsPropertySettable

private func driverIsPropertySettable(_ driver: AudioServerPlugInDriverRef, _ objectID: AudioObjectID, _ clientPID: pid_t, _ address: UnsafePointer<AudioObjectPropertyAddress>, _ outIsSettable: UnsafeMutablePointer<DarwinBoolean>) -> OSStatus {
    let sel = address.pointee.mSelector
    let scope = address.pointee.mScope

    let settableProps: Set<UInt32> = [
        kSelector_ListenerAdded,
        kSelector_ListenerRemoved,
        kSelector_NominalSampleRate,
        kSelector_BufferFrameSize,
        kSelector_VirtualFormat,
        kSelector_VolumeScalar,
        kSelector_VolumeDecibels,
        kSelector_Mute,
        kSelector_LevelScalarValue,
        kSelector_LevelDecibelValue,
        kSelector_BooleanValue
    ]

    let settable = settableProps.contains(sel)
    outIsSettable.pointee = DarwinBoolean(settable)
    halDebugLog("[PROBE] IsSettable sel='\(fourCC(sel))' scope=\(scopeName(scope)) obj=\(getObjectType(objectID)) pid=\(clientPID) -> \(settable)")
    return noErr
}

// MARK: - GetPropertyDataSize

private func driverGetPropertyDataSize(_ driver: AudioServerPlugInDriverRef, _ objectID: AudioObjectID, _ clientPID: pid_t, _ address: UnsafePointer<AudioObjectPropertyAddress>, _ qualifierDataSize: UInt32, _ qualifierData: UnsafeRawPointer?, _ outDataSize: UnsafeMutablePointer<UInt32>) -> OSStatus {
    let sel = address.pointee.mSelector
    let scope = address.pointee.mScope
    let element = address.pointee.mElement
    DriverState.shared.noteObjectAccess(objectID)
    halDebugLog("[PROBE] GetSize sel='\(fourCC(sel))' scope=\(scopeName(scope)) elem=\(element) obj=\(getObjectType(objectID)) pid=\(clientPID)")

    // UInt32 properties
    let uint32Props: Set<UInt32> = [
        kSelector_BaseClass, kSelector_Class, kSelector_Owner, kSelector_TransportType,
        kSelector_ClockDomain, kSelector_DeviceIsAlive, kSelector_DeviceIsRunning,
        kSelector_CanBeDefault, kSelector_CanBeSystemDefault, kSelector_Latency,
        kSelector_SafetyOffset, kSelector_IsHidden, kSelector_BufferFrameSize,
        kSelector_ZeroTimePeriod, kSelector_ClockAlgorithm, kSelector_ClockIsStable,
        kSelector_StreamIsActive, kSelector_StreamDirection, kSelector_TerminalType,
        kSelector_StartingChannel, kSelector_Identify, kSelector_Mute,
        kSelector_BooleanValue, kSelector_ControlScope, kSelector_ControlElement
    ]

    if uint32Props.contains(sel) {
        outDataSize.pointee = UInt32(MemoryLayout<UInt32>.size)
        return noErr
    }

    // Float64 properties
    if sel == kSelector_NominalSampleRate {
        outDataSize.pointee = UInt32(MemoryLayout<Float64>.size)
        return noErr
    }

    // Float32 properties (volume values and conversions)
    let float32Props: Set<UInt32> = [
        kSelector_VolumeScalar, kSelector_VolumeDecibels,
        kSelector_VolumeScalarToDecibels, kSelector_VolumeDecibelsToScalar,
        kSelector_LevelScalarValue, kSelector_LevelDecibelValue,
        kSelector_LevelScalarToDecibels, kSelector_LevelDecibelsToScalar
    ]
    if float32Props.contains(sel) {
        outDataSize.pointee = UInt32(MemoryLayout<Float32>.size)
        return noErr
    }

    // CFString properties
    let cfstringProps: Set<UInt32> = [
        kSelector_Creator, kSelector_Name, kSelector_Manufacturer, kSelector_DeviceUID, kSelector_ModelUID,
        kSelector_ResourceBundle, kSelector_BundleID, kSelector_SerialNumber,
        kSelector_FirmwareVersion, kSelector_ConfigApp
    ]

    if cfstringProps.contains(sel) {
        outDataSize.pointee = UInt32(MemoryLayout<CFString>.size)
        return noErr
    }

    // Special cases
    switch sel {
    case kSelector_ListenerAdded, kSelector_ListenerRemoved:
        outDataSize.pointee = UInt32(MemoryLayout<AudioObjectPropertyAddress>.size)

    case kSelector_DeviceList:
        outDataSize.pointee = UInt32(MemoryLayout<AudioObjectID>.size)  // 1 device

    case kSelector_OwnedObjects:
        let owned = ownedObjects(
            for: objectID,
            scope: scope,
            qualifierClass: qualifierClassID(size: qualifierDataSize, data: qualifierData)
        )
        outDataSize.pointee = UInt32(MemoryLayout<AudioObjectID>.size * owned.count)

    case kSelector_Streams:
        outDataSize.pointee = UInt32(MemoryLayout<AudioObjectID>.size * streamObjects(scope: scope).count)

    case kSelector_RelatedDevices:
        outDataSize.pointee = UInt32(MemoryLayout<AudioObjectID>.size)

    case kSelector_AvailableSampleRates:
        outDataSize.pointee = UInt32(MemoryLayout<AudioValueRange>.size * kSupportedSampleRates.count)

    case kSelector_BufferSizeRange:
        outDataSize.pointee = UInt32(MemoryLayout<AudioValueRange>.size)

    case kSelector_VirtualFormat, kSelector_PhysicalFormat:
        outDataSize.pointee = UInt32(MemoryLayout<AudioStreamBasicDescription>.size)

    case kSelector_AvailableVirtualFmts, kSelector_AvailablePhysicalFmts:
        outDataSize.pointee = UInt32(MemoryLayout<AudioStreamRangedDescription>.size * kSupportedSampleRates.count)

    case kSelector_StreamConfig:
        outDataSize.pointee = UInt32(MemoryLayout<AudioBufferList>.size)

    case kSelector_VolumeRangeDecibels, kSelector_LevelDecibelRange:
        outDataSize.pointee = UInt32(MemoryLayout<AudioValueRange>.size)

    case kSelector_ControlList:
        outDataSize.pointee = objectID == kDeviceObjectID
            ? UInt32(MemoryLayout<AudioObjectID>.size * 2)
            : 0

    case kSelector_CustomPropertyInfo, kSelector_BoxList, kSelector_TranslateUID:
        outDataSize.pointee = 0

    case kSelector_PreferredStereo:
        outDataSize.pointee = UInt32(MemoryLayout<UInt32>.size * 2)

    case kSelector_PreferredLayout:
        // AudioChannelLayout header: mChannelLayoutTag(4) + mChannelBitmap(4) +
        // mNumberChannelDescriptions(4) = 12 bytes. We use a known tag so no
        // per-channel descriptions are needed.
        outDataSize.pointee = 12

    case kSelector_Icon:
        outDataSize.pointee = 0  // Not implemented

    default:
        halLog("Unknown property size: '\(fourCC(sel))' (0x\(String(format: "%08X", sel))) for \(getObjectType(objectID))")
        return kAudioHardwareUnknownPropertyError
    }

    return noErr
}

// MARK: - GetPropertyData

private func driverGetPropertyData(_ driver: AudioServerPlugInDriverRef, _ objectID: AudioObjectID, _ clientPID: pid_t, _ address: UnsafePointer<AudioObjectPropertyAddress>, _ qualifierDataSize: UInt32, _ qualifierData: UnsafeRawPointer?, _ inDataSize: UInt32, _ outDataSize: UnsafeMutablePointer<UInt32>, _ outData: UnsafeMutableRawPointer) -> OSStatus {
    let sel = address.pointee.mSelector
    let scope = address.pointee.mScope
    let element = address.pointee.mElement
    let state = DriverState.shared
    let configuration = state.activeConfiguration()
    state.noteObjectAccess(objectID)
    halDebugLog("[PROBE] GetData sel='\(fourCC(sel))' scope=\(scopeName(scope)) elem=\(element) obj=\(getObjectType(objectID)) pid=\(clientPID) inSize=\(inDataSize)")

    switch sel {
    // Class IDs
    case kSelector_BaseClass:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        let baseClassID: UInt32
        switch objectID {
        case kVolumeControlObjectID: baseClassID = kClassID_LevelControl
        case kMuteControlObjectID: baseClassID = kClassID_BooleanControl
        default: baseClassID = kClassID_Object
        }
        outData.storeBytes(of: baseClassID, as: UInt32.self)
        outDataSize.pointee = 4

    case kSelector_Class:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        let classID: UInt32
        switch objectID {
        case kPlugInObjectID: classID = kClassID_PlugIn
        case kDeviceObjectID: classID = kClassID_Device
        case kInputStreamObjectID, kOutputStreamObjectID: classID = kClassID_Stream
        case kVolumeControlObjectID: classID = kClassID_VolumeControl
        case kMuteControlObjectID: classID = kClassID_MuteControl
        default: classID = kClassID_Object
        }
        outData.storeBytes(of: classID, as: UInt32.self)
        outDataSize.pointee = 4

    case kSelector_Owner:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        let owner: AudioObjectID
        switch objectID {
        case kPlugInObjectID: owner = kAudioObjectUnknown
        case kDeviceObjectID: owner = kPlugInObjectID
        case kInputStreamObjectID, kOutputStreamObjectID: owner = kDeviceObjectID
        case kVolumeControlObjectID, kMuteControlObjectID: owner = kDeviceObjectID
        default: owner = kAudioObjectUnknown
        }
        outData.storeBytes(of: owner, as: AudioObjectID.self)
        outDataSize.pointee = 4

    // String properties
    case kSelector_Name:
        let requiredSize = UInt32(MemoryLayout<CFString>.size)
        guard inDataSize >= requiredSize else { return kAudioHardwareBadPropertySizeError }
        let name: String
        switch objectID {
        case kDeviceObjectID: name = "SotF Virtual Audio"
        case kInputStreamObjectID: name = "SotF Input"
        case kOutputStreamObjectID: name = "SotF Output"
        case kVolumeControlObjectID: name = "SotF Volume"
        case kMuteControlObjectID: name = "SotF Mute"
        default: name = "SotF HAL"
        }
        let cfStr = createCFString(name)
        outData.storeBytes(of: cfStr.toOpaque(), as: UnsafeRawPointer.self)
        outDataSize.pointee = requiredSize

    case kSelector_Manufacturer:
        let requiredSize = UInt32(MemoryLayout<CFString>.size)
        guard inDataSize >= requiredSize else { return kAudioHardwareBadPropertySizeError }
        let cfStr = createCFString("Spinorama")
        outData.storeBytes(of: cfStr.toOpaque(), as: UnsafeRawPointer.self)
        outDataSize.pointee = requiredSize

    case kSelector_DeviceUID:
        let requiredSize = UInt32(MemoryLayout<CFString>.size)
        guard inDataSize >= requiredSize else { return kAudioHardwareBadPropertySizeError }
        let cfStr = createCFString("SotFVirtualAudioDevice_UID")
        outData.storeBytes(of: cfStr.toOpaque(), as: UnsafeRawPointer.self)
        outDataSize.pointee = requiredSize

    case kSelector_ModelUID:
        let requiredSize = UInt32(MemoryLayout<CFString>.size)
        guard inDataSize >= requiredSize else { return kAudioHardwareBadPropertySizeError }
        let cfStr = createCFString("SotFVirtualAudioDevice_ModelUID")
        outData.storeBytes(of: cfStr.toOpaque(), as: UnsafeRawPointer.self)
        outDataSize.pointee = requiredSize

    case kSelector_Creator, kSelector_BundleID:
        let requiredSize = UInt32(MemoryLayout<CFString>.size)
        guard inDataSize >= requiredSize else { return kAudioHardwareBadPropertySizeError }
        let cfStr = createCFString("org.spinorama.sotf-hal")
        outData.storeBytes(of: cfStr.toOpaque(), as: UnsafeRawPointer.self)
        outDataSize.pointee = requiredSize

    case kSelector_ResourceBundle, kSelector_SerialNumber, kSelector_FirmwareVersion, kSelector_ConfigApp:
        let requiredSize = UInt32(MemoryLayout<CFString>.size)
        guard inDataSize >= requiredSize else { return kAudioHardwareBadPropertySizeError }
        let cfStr = createCFString("")
        outData.storeBytes(of: cfStr.toOpaque(), as: UnsafeRawPointer.self)
        outDataSize.pointee = requiredSize

    // Plugin properties
    case kSelector_DeviceList:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        outData.storeBytes(of: kDeviceObjectID, as: AudioObjectID.self)
        outDataSize.pointee = 4
        halLog("Returning device list: [\(kDeviceObjectID)]")

    case kSelector_ListenerAdded, kSelector_ListenerRemoved:
        let requiredSize = UInt32(MemoryLayout<AudioObjectPropertyAddress>.size)
        guard inDataSize >= requiredSize else { return kAudioHardwareBadPropertySizeError }
        let listenerAddress = AudioObjectPropertyAddress(
            mSelector: kAudioObjectPropertySelectorWildcard,
            mScope: kAudioObjectPropertyScopeWildcard,
            mElement: kAudioObjectPropertyElementWildcard
        )
        outData.storeBytes(of: listenerAddress, as: AudioObjectPropertyAddress.self)
        outDataSize.pointee = requiredSize

    // Owned objects
    case kSelector_OwnedObjects:
        let owned = ownedObjects(
            for: objectID,
            scope: scope,
            qualifierClass: qualifierClassID(size: qualifierDataSize, data: qualifierData)
        )
        let maxCount = Int(inDataSize) / MemoryLayout<AudioObjectID>.stride
        let countToWrite = min(owned.count, maxCount)
        let ids = outData.assumingMemoryBound(to: AudioObjectID.self)
        for index in 0..<countToWrite {
            ids[index] = owned[index]
        }
        outDataSize.pointee = UInt32(MemoryLayout<AudioObjectID>.size * countToWrite)

    // Device properties
    case kSelector_TransportType:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        outData.storeBytes(of: kTransport_Virtual, as: UInt32.self)
        outDataSize.pointee = 4

    case kSelector_RelatedDevices:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        outData.storeBytes(of: kDeviceObjectID, as: AudioObjectID.self)
        outDataSize.pointee = 4

    case kSelector_ClockDomain:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        outData.storeBytes(of: UInt32(0), as: UInt32.self)
        outDataSize.pointee = 4

    case kSelector_ClockAlgorithm:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        // kAudioDeviceClockAlgorithmSimpleIIR = 1
        outData.storeBytes(of: UInt32(1), as: UInt32.self)
        outDataSize.pointee = 4

    case kSelector_DeviceIsAlive, kSelector_ClockIsStable:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        outData.storeBytes(of: UInt32(1), as: UInt32.self)
        outDataSize.pointee = 4

    case kSelector_DeviceIsRunning:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        outData.storeBytes(of: state.isRunning ? UInt32(1) : UInt32(0), as: UInt32.self)
        outDataSize.pointee = 4

    case kSelector_CanBeDefault, kSelector_CanBeSystemDefault:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        // In production, SotF Virtual Audio is output-only (capture flows
        // exclusively through authenticated shared memory to sotf-daemon).
        #if SOTF_HAL_TESTING
        let canBe: UInt32 = (sel == kSelector_CanBeSystemDefault && scope == kScope_Input) ? 0 : 1
        #else
        let canBe: UInt32 = (scope == kScope_Input) ? 0 : 1
        #endif
        outData.storeBytes(of: canBe, as: UInt32.self)
        outDataSize.pointee = 4

    case kSelector_Latency:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        // Return latency based on object
        let latency: UInt32
        switch objectID {
        case kDeviceObjectID:
            latency = configuration.bufferFrames
        case kInputStreamObjectID, kOutputStreamObjectID:
            latency = 0
        default:
            latency = 0
        }
        outData.storeBytes(of: latency, as: UInt32.self)
        outDataSize.pointee = 4

    case kSelector_SafetyOffset:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        // Safety offset in frames
        outData.storeBytes(of: UInt32(0), as: UInt32.self)
        outDataSize.pointee = 4

    case kSelector_IsHidden, kSelector_Identify:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        outData.storeBytes(of: UInt32(0), as: UInt32.self)
        outDataSize.pointee = 4

    case kSelector_NominalSampleRate:
        guard inDataSize >= 8 else { return kAudioHardwareBadPropertySizeError }
        outData.storeBytes(of: configuration.sampleRate, as: Float64.self)
        outDataSize.pointee = 8

    case kSelector_AvailableSampleRates:
        let maxCount = Int(inDataSize) / MemoryLayout<AudioValueRange>.stride
        let countToWrite = min(kSupportedSampleRates.count, maxCount)
        let ranges = outData.assumingMemoryBound(to: AudioValueRange.self)
        for i in 0..<countToWrite {
            let rate = kSupportedSampleRates[i]
            ranges[i] = AudioValueRange(mMinimum: rate, mMaximum: rate)
        }
        outDataSize.pointee = UInt32(MemoryLayout<AudioValueRange>.size * countToWrite)

    case kSelector_BufferFrameSize:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        outData.storeBytes(of: configuration.bufferFrames, as: UInt32.self)
        outDataSize.pointee = 4

    case kSelector_ZeroTimePeriod:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        outData.storeBytes(of: kZeroTimeStampPeriod, as: UInt32.self)
        outDataSize.pointee = 4

    case kSelector_BufferSizeRange:
        let requiredSize = UInt32(MemoryLayout<AudioValueRange>.size)
        guard inDataSize >= requiredSize else { return kAudioHardwareBadPropertySizeError }
        outData.storeBytes(of: AudioValueRange(mMinimum: 64, mMaximum: 4096), as: AudioValueRange.self)
        outDataSize.pointee = requiredSize

    case kSelector_Streams:
        let streams = streamObjects(scope: scope)
        let requiredSize = UInt32(MemoryLayout<AudioObjectID>.size * streams.count)
        guard inDataSize >= requiredSize else { return kAudioHardwareBadPropertySizeError }
        for (index, stream) in streams.enumerated() {
            outData.assumingMemoryBound(to: AudioObjectID.self)[index] = stream
        }
        outDataSize.pointee = requiredSize

    case kSelector_PreferredStereo:
        guard inDataSize >= 8 else { return kAudioHardwareBadPropertySizeError }
        let channels = outData.assumingMemoryBound(to: UInt32.self)
        channels[0] = 1
        channels[1] = 2
        outDataSize.pointee = 8

    case kSelector_StreamConfig:
        let requiredSize = UInt32(MemoryLayout<AudioBufferList>.size)
        guard inDataSize >= requiredSize else { return kAudioHardwareBadPropertySizeError }
        // Both directions expose one interleaved buffer with the active geometry.
        var bufferList = AudioBufferList()
        bufferList.mNumberBuffers = 1
        bufferList.mBuffers.mNumberChannels = configuration.channelCount
        bufferList.mBuffers.mDataByteSize = 0
        bufferList.mBuffers.mData = nil
        outData.storeBytes(of: bufferList, as: AudioBufferList.self)
        outDataSize.pointee = requiredSize

    // Stream properties
    case kSelector_StreamIsActive:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        outData.storeBytes(of: UInt32(1), as: UInt32.self)
        outDataSize.pointee = 4

    case kSelector_StreamDirection:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        // 0 = output (playback), 1 = input (recording)
        let direction: UInt32 = (objectID == kInputStreamObjectID) ? 1 : 0
        outData.storeBytes(of: direction, as: UInt32.self)
        outDataSize.pointee = 4

    case kSelector_TerminalType:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        let terminal: UInt32 = (objectID == kInputStreamObjectID) ? kTerminal_Microphone : kTerminal_Speaker
        outData.storeBytes(of: terminal, as: UInt32.self)
        outDataSize.pointee = 4

    case kSelector_StartingChannel:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        outData.storeBytes(of: UInt32(1), as: UInt32.self)
        outDataSize.pointee = 4

    case kSelector_VirtualFormat, kSelector_PhysicalFormat:
        let requiredSize = UInt32(MemoryLayout<AudioStreamBasicDescription>.size)
        guard inDataSize >= requiredSize else { return kAudioHardwareBadPropertySizeError }
        var asbd = AudioStreamBasicDescription()
        asbd.mSampleRate = configuration.sampleRate
        asbd.mFormatID = kAudioFormatLinearPCM
        asbd.mFormatFlags = kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked
        asbd.mBytesPerPacket = UInt32(configuration.channelCount) * 4
        asbd.mFramesPerPacket = 1
        asbd.mBytesPerFrame = UInt32(configuration.channelCount) * 4
        asbd.mChannelsPerFrame = configuration.channelCount
        asbd.mBitsPerChannel = 32
        outData.storeBytes(of: asbd, as: AudioStreamBasicDescription.self)
        outDataSize.pointee = requiredSize

    case kSelector_AvailableVirtualFmts, kSelector_AvailablePhysicalFmts:
        let maxCount = Int(inDataSize) / MemoryLayout<AudioStreamRangedDescription>.stride
        let countToWrite = min(kSupportedSampleRates.count, maxCount)
        let formats = outData.assumingMemoryBound(to: AudioStreamRangedDescription.self)
        for i in 0..<countToWrite {
            let rate = kSupportedSampleRates[i]
            var asbd = AudioStreamBasicDescription()
            asbd.mSampleRate = rate
            asbd.mFormatID = kAudioFormatLinearPCM
            asbd.mFormatFlags = kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked
            asbd.mBytesPerPacket = UInt32(configuration.channelCount) * 4
            asbd.mFramesPerPacket = 1
            asbd.mBytesPerFrame = UInt32(configuration.channelCount) * 4
            asbd.mChannelsPerFrame = configuration.channelCount
            asbd.mBitsPerChannel = 32
            formats[i] = AudioStreamRangedDescription(
                mFormat: asbd,
                mSampleRateRange: AudioValueRange(mMinimum: rate, mMaximum: rate)
            )
        }
        outDataSize.pointee = UInt32(MemoryLayout<AudioStreamRangedDescription>.size * countToWrite)

    // Volume/mute controls (device-level selectors and control selectors
    // read the same DriverState volume)
    case kSelector_ControlScope:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        outData.storeBytes(of: kScope_Output, as: UInt32.self)
        outDataSize.pointee = 4

    case kSelector_ControlElement:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        outData.storeBytes(of: UInt32(0), as: UInt32.self)
        outDataSize.pointee = 4

    case kSelector_VolumeScalar, kSelector_LevelScalarValue:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        outData.storeBytes(of: state.outputVolume().scalar, as: Float32.self)
        outDataSize.pointee = 4

    case kSelector_VolumeDecibels, kSelector_LevelDecibelValue:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        outData.storeBytes(of: volumeScalarToDecibels(state.outputVolume().scalar), as: Float32.self)
        outDataSize.pointee = 4

    case kSelector_VolumeRangeDecibels, kSelector_LevelDecibelRange:
        let requiredSize = UInt32(MemoryLayout<AudioValueRange>.size)
        guard inDataSize >= requiredSize else { return kAudioHardwareBadPropertySizeError }
        outData.storeBytes(
            of: AudioValueRange(mMinimum: Float64(kVolumeMinDecibels), mMaximum: 0),
            as: AudioValueRange.self
        )
        outDataSize.pointee = requiredSize

    case kSelector_VolumeScalarToDecibels, kSelector_LevelScalarToDecibels:
        guard inDataSize >= UInt32(MemoryLayout<Float32>.size) else {
            return kAudioHardwareBadPropertySizeError
        }
        let scalar = outData.load(as: Float32.self)
        outData.storeBytes(of: volumeScalarToDecibels(scalar), as: Float32.self)
        outDataSize.pointee = 4

    case kSelector_VolumeDecibelsToScalar, kSelector_LevelDecibelsToScalar:
        guard inDataSize >= UInt32(MemoryLayout<Float32>.size) else {
            return kAudioHardwareBadPropertySizeError
        }
        let decibels = outData.load(as: Float32.self)
        outData.storeBytes(of: volumeDecibelsToScalar(decibels), as: Float32.self)
        outDataSize.pointee = 4

    case kSelector_Mute, kSelector_BooleanValue:
        guard inDataSize >= 4 else { return kAudioHardwareBadPropertySizeError }
        outData.storeBytes(of: state.outputVolume().muted ? UInt32(1) : UInt32(0), as: UInt32.self)
        outDataSize.pointee = 4

    case kSelector_ControlList:
        if objectID == kDeviceObjectID {
            let controls: [AudioObjectID] = [kVolumeControlObjectID, kMuteControlObjectID]
            let maxCount = Int(inDataSize) / MemoryLayout<AudioObjectID>.stride
            let countToWrite = min(controls.count, maxCount)
            let ids = outData.assumingMemoryBound(to: AudioObjectID.self)
            for index in 0..<countToWrite {
                ids[index] = controls[index]
            }
            outDataSize.pointee = UInt32(MemoryLayout<AudioObjectID>.size * countToWrite)
        } else {
            outDataSize.pointee = 0
        }

    // Empty lists
    case kSelector_PreferredLayout:
        guard inDataSize >= 12 else { return kAudioHardwareBadPropertySizeError }
        // Return an AudioChannelLayout describing the current channel count.
        // Header is 12 bytes (tag + bitmap + numDescriptions) and we use a
        // known layout tag so no per-channel descriptions are required.
        // - 1 channel  → Mono                   = (100 << 16) | 1
        // - 2 channels → Stereo                 = (101 << 16) | 2
        // - N channels → DiscreteInOrder | N    = (147 << 16) | N
        let channels = configuration.channelCount
        let layoutTag: UInt32
        switch channels {
        case 1: layoutTag = (UInt32(100) << 16) | 1
        case 2: layoutTag = (UInt32(101) << 16) | 2
        default: layoutTag = (UInt32(147) << 16) | channels
        }
        let layoutPtr = outData.assumingMemoryBound(to: UInt32.self)
        layoutPtr[0] = layoutTag      // mChannelLayoutTag
        layoutPtr[1] = 0              // mChannelBitmap (unused with named tag)
        layoutPtr[2] = 0              // mNumberChannelDescriptions
        outDataSize.pointee = 12

    case kSelector_CustomPropertyInfo, kSelector_BoxList, kSelector_TranslateUID, kSelector_Icon:
        outDataSize.pointee = 0

    default:
        halLog("Unknown property get: '\(fourCC(sel))' (0x\(String(format: "%08X", sel))) for \(getObjectType(objectID))")
        return kAudioHardwareUnknownPropertyError
    }

    return noErr
}

// MARK: - SetPropertyData

private func driverSetPropertyData(_ driver: AudioServerPlugInDriverRef, _ objectID: AudioObjectID, _ clientPID: pid_t, _ address: UnsafePointer<AudioObjectPropertyAddress>, _ qualifierDataSize: UInt32, _ qualifierData: UnsafeRawPointer?, _ dataSize: UInt32, _ data: UnsafeRawPointer) -> OSStatus {
    let sel = address.pointee.mSelector
    let scope = address.pointee.mScope
    let element = address.pointee.mElement
    let state = DriverState.shared
    state.noteObjectAccess(objectID)
    halDebugLog("[PROBE] SetData sel='\(fourCC(sel))' scope=\(scopeName(scope)) elem=\(element) obj=\(getObjectType(objectID)) pid=\(clientPID) dataSize=\(dataSize)")

    switch sel {
    case kSelector_ListenerAdded, kSelector_ListenerRemoved:
        if dataSize >= UInt32(MemoryLayout<AudioObjectPropertyAddress>.size) {
            let listenerAddress = data.load(as: AudioObjectPropertyAddress.self)
            halDebugLog("Listener \(sel == kSelector_ListenerAdded ? "added" : "removed"): obj=\(getObjectType(objectID)) sel='\(fourCC(listenerAddress.mSelector))' scope=\(scopeName(listenerAddress.mScope)) elem=\(listenerAddress.mElement)")
        }

    case kSelector_NominalSampleRate:
        guard dataSize >= UInt32(MemoryLayout<Float64>.size) else {
            return kAudioHardwareBadPropertySizeError
        }
        let newRate = data.load(as: Float64.self)
        guard kSupportedSampleRates.contains(newRate) else {
            halLog("Rejected sample rate: \(newRate)")
            return kAudioDeviceUnsupportedFormatError
        }
        guard state.stageHostConfiguration(sampleRate: UInt32(newRate)) else {
            return kAudioHardwareIllegalOperationError
        }
        halLog("Queued sample rate request: \(newRate)")

    case kSelector_BufferFrameSize:
        guard dataSize >= UInt32(MemoryLayout<UInt32>.size) else {
            return kAudioHardwareBadPropertySizeError
        }
        let newSize = data.load(as: UInt32.self)
        guard newSize >= 64 && newSize <= 4096 else {
            halLog("Rejected buffer size: \(newSize)")
            return kAudioHardwareIllegalOperationError
        }
        guard state.stageHostConfiguration(bufferFrames: newSize) else {
            return kAudioHardwareIllegalOperationError
        }
        halLog("Queued buffer size request: \(newSize)")

    case kSelector_PhysicalFormat:
        // The physical format follows the nominal rate. A format change is
        // asynchronous, so reporting success here lets clients use it before
        // the daemon has committed the new geometry. Clients can set the
        // device's nominal rate and wait for its change notification.
        return kAudioHardwareIllegalOperationError

    case kSelector_VirtualFormat:
        guard dataSize >= UInt32(MemoryLayout<AudioStreamBasicDescription>.size) else {
            return kAudioHardwareBadPropertySizeError
        }
        let asbd = data.load(as: AudioStreamBasicDescription.self)
        let active = state.activeConfiguration()
        let requestedRate: UInt32?
        if asbd.mSampleRate > 0 {
            guard kSupportedSampleRates.contains(asbd.mSampleRate) else {
                halLog("Rejected format sample rate: \(asbd.mSampleRate)")
                return kAudioDeviceUnsupportedFormatError
            }
            requestedRate = UInt32(asbd.mSampleRate)
        } else {
            requestedRate = nil
        }

        let requestedChannels: UInt32?
        if asbd.mChannelsPerFrame >= 1 && asbd.mChannelsPerFrame <= kMaxChannelCount {
            requestedChannels = asbd.mChannelsPerFrame
        } else if asbd.mChannelsPerFrame == 0 {
            requestedChannels = nil
        } else {
            halLog("Rejected format channel count: \(asbd.mChannelsPerFrame)")
            return kAudioDeviceUnsupportedFormatError
        }

        if requestedRate == nil && requestedChannels == nil {
            return noErr
        }
        guard state.stageHostConfiguration(
            sampleRate: requestedRate,
            channelCount: requestedChannels
        ) else {
            return kAudioHardwareIllegalOperationError
        }
        halLog(
            "Queued format request: sampleRate=\(requestedRate.map(String.init) ?? String(active.sampleRate)), "
                + "channels=\(requestedChannels.map(String.init) ?? String(active.channelCount))"
        )

    case kSelector_VolumeScalar, kSelector_LevelScalarValue:
        guard dataSize >= UInt32(MemoryLayout<Float32>.size) else {
            return kAudioHardwareBadPropertySizeError
        }
        let value = data.load(as: Float32.self)
        guard value.isFinite else {
            halLog("Rejected non-finite volume scalar: \(value)")
            return kAudioHardwareIllegalOperationError
        }
        state.commitOutputVolume(scalar: value)

    case kSelector_VolumeDecibels, kSelector_LevelDecibelValue:
        guard dataSize >= UInt32(MemoryLayout<Float32>.size) else {
            return kAudioHardwareBadPropertySizeError
        }
        let value = data.load(as: Float32.self)
        guard value.isFinite else {
            halLog("Rejected non-finite volume decibels: \(value)")
            return kAudioHardwareIllegalOperationError
        }
        state.commitOutputVolume(scalar: volumeDecibelsToScalar(value))

    case kSelector_Mute, kSelector_BooleanValue:
        guard dataSize >= UInt32(MemoryLayout<UInt32>.size) else {
            return kAudioHardwareBadPropertySizeError
        }
        let value = data.load(as: UInt32.self)
        state.commitOutputVolume(muted: value != 0)

    default:
        halLog("SetProperty ignored: '\(fourCC(sel))'")
    }

    return noErr
}

// MARK: - Property Change Notification

private func notifyPropertyChanged(objectID: AudioObjectID, selector: UInt32, scope: UInt32 = kScope_Global, element: UInt32 = 0) {
    let state = DriverState.shared
    guard state.canNotifyPropertyChange(objectID: objectID) else {
        halDebugLog("Skipping PropertiesChanged for invalid or undiscovered object \(getObjectType(objectID)) selector '\(fourCC(selector))'")
        return
    }
    guard let host = state.host else { return }

    var address = AudioObjectPropertyAddress(
        mSelector: selector,
        mScope: scope,
        mElement: element
    )

    // AudioServerPlugInHostRef is const AudioServerPlugInHostInterface*
    // So host.pointee gives us the AudioServerPlugInHostInterface directly
    let hostInterface = host.pointee
    _ = hostInterface.PropertiesChanged(host, objectID, 1, &address)
}

// MARK: - IO Operations

private func driverStartIO(_ driver: AudioServerPlugInDriverRef, _ deviceObjectID: AudioObjectID, _ clientID: UInt32) -> OSStatus {
    halLog("StartIO: device=\(deviceObjectID) client=\(clientID)")

    let state = DriverState.shared
    state.noticeConsoleSessionChange()
    let lease = state.acquireSharedAudioForCallback()
    let sharedAudio = lease.buffer
    defer { state.finishSharedAudioCallback(slot: lease.slot) }

    // Check if driver is being disposed to prevent race conditions
    if state.isDisposed {
        halLog("StartIO rejected: driver is being disposed")
        return kAudioHardwareIllegalOperationError
    }

    let clientState = state.startIOClient(clientID)

    if clientState.wasIdle {
        // First client - start the clock
        let configuration = state.activeConfiguration()
        state.clock.start(sampleRate: configuration.sampleRate)
        state.inputRingBuffer?.reset()
        state.outputRingBuffer?.reset()
        state.startMaintenanceTasks()
        sharedAudio.setActive(true)
        halLog("IO started, clock running (activeClients=\(clientState.count))")

        // Log SharedMemory state for debugging
        halLog("SharedMemory state: \(sharedAudio.connectionStateDebug)")

        // Log device configuration
        halLog("Device config: sampleRate=\(configuration.sampleRate), bufferFrameSize=\(configuration.bufferFrames), channels=\(configuration.channelCount)")
    } else if !clientState.inserted {
        halLog("StartIO duplicate ignored for active client=\(clientID) activeClients=\(clientState.count)")
    } else {
        halLog("StartIO added overlapping client=\(clientID) activeClients=\(clientState.count)")
    }

    return noErr
}

private func driverStopIO(_ driver: AudioServerPlugInDriverRef, _ deviceObjectID: AudioObjectID, _ clientID: UInt32) -> OSStatus {
    halLog("StopIO: device=\(deviceObjectID) client=\(clientID)")

    let state = DriverState.shared
    let lease = state.acquireSharedAudioForCallback()
    let sharedAudio = lease.buffer
    defer { state.finishSharedAudioCallback(slot: lease.slot) }
    let clientState = state.stopIOClient(clientID)

    if clientState.isIdle {
        state.clock.stop()
        sharedAudio.setActive(false)
        halLog("IO stopped (activeClients=0)")
    } else if !clientState.wasActive {
        halLog("StopIO ignored for inactive client=\(clientID) activeClients=\(clientState.count)")
    } else {
        halLog("StopIO removed client=\(clientID) activeClients=\(clientState.count)")
    }

    return noErr
}

private func driverGetZeroTimeStamp(_ driver: AudioServerPlugInDriverRef, _ deviceObjectID: AudioObjectID, _ clientID: UInt32, _ outSampleTime: UnsafeMutablePointer<Float64>, _ outHostTime: UnsafeMutablePointer<UInt64>, _ outSeed: UnsafeMutablePointer<UInt64>) -> OSStatus {
    let state = DriverState.shared
    guard let (sampleTime, hostTime, seed) = state.clock.getZeroTimeStamp(period: kZeroTimeStampPeriod) else {
        return kAudioHardwareNotRunningError
    }

    outSampleTime.pointee = sampleTime
    outHostTime.pointee = hostTime
    outSeed.pointee = seed

#if SOTF_AUDIO_TRACE
    let callCount = sotf_atomic_fetch_add_u64(&gZeroTimeLogCount, 1)
    if callCount == 1 || callCount % 1000 == 0 {
        halDebugLog("GetZeroTimeStamp[#\(callCount)]: sampleTime=\(sampleTime), hostTime=\(hostTime), seed=\(seed)")
    }
#endif

    return noErr
}

#if SOTF_AUDIO_TRACE
private func ioOperationName(_ operationID: UInt32) -> String {
    switch operationID {
    case kIOOperation_Thread: return "Thread"
    case kIOOperation_Cycle: return "Cycle"
    case kIOOperation_ReadInput: return "ReadInput"
    case kIOOperation_ConvertInput: return "ConvertInput"
    case kIOOperation_ProcessInput: return "ProcessInput"
    case kIOOperation_ProcessOutput: return "ProcessOutput"
    case kIOOperation_MixOutput: return "MixOutput"
    case kIOOperation_ProcessMix: return "ProcessMix"
    case kIOOperation_ConvertMix: return "ConvertMix"
    case kIOOperation_WriteMix: return "WriteMix"
    default: return "Unknown"
    }
}
#endif

private func driverWillDoIOOperation(_ driver: AudioServerPlugInDriverRef, _ deviceObjectID: AudioObjectID, _ clientID: UInt32, _ operationID: UInt32, _ outWillDo: UnsafeMutablePointer<DarwinBoolean>, _ outWillDoInPlace: UnsafeMutablePointer<DarwinBoolean>) -> OSStatus {
    // We support:
    // - Cycle: IO timing notifications
    // - ReadInput: Provide audio to clients (recording/loopback from virtual device)
    // - WriteMix: Receive audio from playback clients
    #if SOTF_HAL_TESTING
    let willDo = (operationID == kIOOperation_Cycle ||
                  operationID == kIOOperation_ReadInput ||
                  operationID == kIOOperation_WriteMix)
    #else
    let willDo = (operationID == kIOOperation_Cycle ||
                  operationID == kIOOperation_WriteMix)
    #endif
    outWillDo.pointee = DarwinBoolean(willDo)
    outWillDoInPlace.pointee = DarwinBoolean(true)

#if SOTF_AUDIO_TRACE
    let opName = ioOperationName(operationID)
    halDebugLog("WillDoIOOperation: op=\(opName) (0x\(String(format: "%08X", operationID)) '\(fourCC(operationID))'), willDo=\(willDo)")
#endif

    return noErr
}

private func driverBeginIOOperation(_ driver: AudioServerPlugInDriverRef, _ deviceObjectID: AudioObjectID, _ clientID: UInt32, _ operationID: UInt32, _ ioBufferFrameSize: UInt32, _ ioCycleInfo: UnsafePointer<AudioServerPlugInIOCycleInfo>) -> OSStatus {
    return noErr
}

private func peakMagnitude(_ buffer: UnsafePointer<Float>, sampleCount: Int) -> Float {
    var peak: Float = 0.0
    for index in 0..<sampleCount {
        let absSample = abs(buffer[index])
        if absSample > peak {
            peak = absSample
        }
    }
    return peak
}

private func driverDoIOOperation(_ driver: AudioServerPlugInDriverRef, _ deviceObjectID: AudioObjectID, _ streamObjectID: AudioObjectID, _ clientID: UInt32, _ operationID: UInt32, _ ioBufferFrameSize: UInt32, _ ioCycleInfo: UnsafePointer<AudioServerPlugInIOCycleInfo>, _ ioMainBuffer: UnsafeMutableRawPointer?, _ ioSecondaryBuffer: UnsafeMutableRawPointer?) -> OSStatus {

    // Handle Cycle operation (no buffer needed)
    if operationID == kIOOperation_Cycle {
        // Cycle operations notify us about IO timing - no action needed
        return noErr
    }

    guard let buffer = ioMainBuffer else { return noErr }

    let state = DriverState.shared
    let sharedAudioLease = state.acquireSharedAudioForCallback()
    let sharedAudio = sharedAudioLease.buffer
    defer { state.finishSharedAudioCallback(slot: sharedAudioLease.slot) }
    let frameCount = Int(ioBufferFrameSize)
    let channelCount = Int(state.callbackChannelCountSnapshot())
    let sampleCount = frameCount * channelCount
    let floatBuffer = buffer.assumingMemoryBound(to: Float.self)
    guard sharedAudioLease.slot != UInt32.max else {
        if operationID == kIOOperation_ReadInput {
            memset(floatBuffer, 0, sampleCount * MemoryLayout<Float>.size)
        }
        return noErr
    }

    switch operationID {
    case kIOOperation_ReadInput:
        // Provide audio to clients recording from the virtual device. The shared
        // memory ring is currently the capture path (WriteMix -> daemon), so
        // ReadInput must not consume it.
        if state.loopbackEnabled, let outputBuffer = state.outputRingBuffer {
            // Loopback mode: return what was written to output
            _ = outputBuffer.readInterleaved(floatBuffer, frameCount: frameCount)
        } else {
            // No source - provide silence
            memset(floatBuffer, 0, sampleCount * MemoryLayout<Float>.size)
        }

    case kIOOperation_WriteMix:
        var selectedFloatBuffer = floatBuffer
        var selectedSecondaryBuffer = false
        var mainPeakForSelection: Float? = nil
        var secondaryPeakForSelection: Float? = nil

        if let secondaryBuffer = ioSecondaryBuffer {
            let mainPeak = peakMagnitude(floatBuffer, sampleCount: sampleCount)
            mainPeakForSelection = mainPeak
            if mainPeak <= 0.000001 {
                let secondaryFloatBuffer = secondaryBuffer.assumingMemoryBound(to: Float.self)
                let secondaryPeak = peakMagnitude(secondaryFloatBuffer, sampleCount: sampleCount)
                secondaryPeakForSelection = secondaryPeak
                if secondaryPeak > mainPeak {
                    selectedFloatBuffer = secondaryFloatBuffer
                    selectedSecondaryBuffer = true
                }
            }
        }

        // Receive audio from clients (playback to virtual device)
        // Always store in loopback buffer first (ensures audio flows even without daemon)
        if state.loopbackEnabled, let outputBuffer = state.outputRingBuffer {
            _ = outputBuffer.writeInterleaved(selectedFloatBuffer, frameCount: frameCount)
        }

        let isConnected = sharedAudio.isConnected
        let engineReady = sharedAudio.engineReady

#if SOTF_AUDIO_TRACE
        let diagCount = sotf_atomic_fetch_add_u64(&gWriteMixDiagCount, 1)
        let shouldLogDiag = kEnableVerboseHALProbeLogging && (diagCount % 200) == 0

        if kEnableVerboseHALProbeLogging {
            let newReadyState = engineReadyTrackerValue(engineReady)
            let previousReadyState = sotf_atomic_exchange_u32(&gEngineReadyTrackerState, newReadyState)
            if previousReadyState == 0 || previousReadyState != newReadyState {
                os_log("[ENGINE_READY FLIP] %{public}d -> %{public}d (isConnected=%{public}d)",
                       log: logger, type: .debug,
                       previousReadyState == 2 ? 1 : 0,
                       engineReady ? 1 : 0,
                       isConnected ? 1 : 0)
            }
        }

        // Compute RMS and peak of the incoming CoreAudio buffer to verify data is non-zero
        if shouldLogDiag {
            var mainRms: Float = 0.0
            var mainPeak: Float = mainPeakForSelection ?? 0.0
            let checkCount = min(sampleCount, 1024)
            for i in 0..<checkCount {
                let sample = floatBuffer[i]
                mainRms += sample * sample
                if mainPeakForSelection == nil {
                    let absSample = abs(sample)
                    if absSample > mainPeak { mainPeak = absSample }
                }
            }
            mainRms = sqrtf(mainRms / Float(checkCount))

            // Also check ioSecondaryBuffer - CoreAudio may place mixed audio there
            var secRms: Float = 0.0
            var secPeak: Float = secondaryPeakForSelection ?? 0.0
            if let secBuf = ioSecondaryBuffer {
                let secFloat = secBuf.assumingMemoryBound(to: Float.self)
                for i in 0..<checkCount {
                    let sample = secFloat[i]
                    secRms += sample * sample
                    if secondaryPeakForSelection == nil {
                        let absSample = abs(sample)
                        if absSample > secPeak { secPeak = absSample }
                    }
                }
                secRms = sqrtf(secRms / Float(checkCount))
            }

            os_log("[DIAG] WriteMix: conn=%{public}d eng=%{public}d mainRMS=%{public}.6f mainPeak=%{public}.6f secRMS=%{public}.6f secPeak=%{public}.6f frames=%{public}d sec=%{public}d selectedSec=%{public}d",
                   log: logger, type: .debug,
                   isConnected ? 1 : 0,
                   engineReady ? 1 : 0,
                   mainRms, mainPeak, secRms, secPeak, frameCount,
                   ioSecondaryBuffer != nil ? 1 : 0,
                   selectedSecondaryBuffer ? 1 : 0)
        }
#endif

        // Also send to Rust engine if connected and ready
        if isConnected && engineReady {
#if SOTF_AUDIO_TRACE
            let framesWritten = sharedAudio.writeAudio(selectedFloatBuffer, frameCount: frameCount, channelCount: channelCount)
#else
            _ = sharedAudio.writeAudio(selectedFloatBuffer, frameCount: frameCount, channelCount: channelCount)
#endif
            // TRACE: Log frames received from macOS apps and written to shared memory
#if SOTF_AUDIO_TRACE
            if framesWritten > 0 {
                if shouldLogDiag {
                    os_log("[AUDIO FLOW] HAL WriteMix: %d frames from app -> shm", log: logger, type: .debug, framesWritten)
                }
            } else if framesWritten == 0 && shouldLogDiag {
                os_log("[AUDIO FLOW] HAL WriteMix: shared-memory write returned 0 for %d frames", log: logger, type: .debug, frameCount)
            }
#endif
        }
#if SOTF_AUDIO_TRACE
        if (!isConnected || !engineReady) && shouldLogDiag {
            // Log why we're not sending to daemon
            os_log("[AUDIO FLOW] HAL WriteMix: NOT sending to daemon (isConnected=%{public}d, engineReady=%{public}d)",
                   log: logger, type: .debug,
                   isConnected ? 1 : 0,
                   engineReady ? 1 : 0)
        }
#endif

    default:
        break
    }

    return noErr
}

private func driverEndIOOperation(_ driver: AudioServerPlugInDriverRef, _ deviceObjectID: AudioObjectID, _ clientID: UInt32, _ operationID: UInt32, _ ioBufferFrameSize: UInt32, _ ioCycleInfo: UnsafePointer<AudioServerPlugInIOCycleInfo>) -> OSStatus {
    return noErr
}

// MARK: - COM Interface

// Reference count using atomic operations for thread safety
// Multiple CoreAudio clients can call AddRef/Release concurrently
private var gRefCount: Int32 = 1

private let kHRESULTOK: HRESULT = 0
private let kHRESULTNoInterface = HRESULT(bitPattern: 0x80000004)
private let kHRESULTPointer = HRESULT(bitPattern: 0x80000005)

private let kIUnknownUUIDBytes = CFUUIDBytes(
    byte0: 0x00, byte1: 0x00, byte2: 0x00, byte3: 0x00,
    byte4: 0x00, byte5: 0x00, byte6: 0x00, byte7: 0x00,
    byte8: 0xC0, byte9: 0x00, byte10: 0x00, byte11: 0x00,
    byte12: 0x00, byte13: 0x00, byte14: 0x00, byte15: 0x46
)

private let kAudioServerPlugInDriverInterfaceUUIDBytes = CFUUIDBytes(
    byte0: 0xEE, byte1: 0xA5, byte2: 0x77, byte3: 0x3D,
    byte4: 0xCC, byte5: 0x43, byte6: 0x49, byte7: 0xF1,
    byte8: 0x8E, byte9: 0x00, byte10: 0x8F, byte11: 0x96,
    byte12: 0xE7, byte13: 0xD2, byte14: 0x3B, byte15: 0x17
)

private func uuidBytesEqual(_ lhs: CFUUIDBytes, _ rhs: CFUUIDBytes) -> Bool {
    return lhs.byte0 == rhs.byte0 &&
        lhs.byte1 == rhs.byte1 &&
        lhs.byte2 == rhs.byte2 &&
        lhs.byte3 == rhs.byte3 &&
        lhs.byte4 == rhs.byte4 &&
        lhs.byte5 == rhs.byte5 &&
        lhs.byte6 == rhs.byte6 &&
        lhs.byte7 == rhs.byte7 &&
        lhs.byte8 == rhs.byte8 &&
        lhs.byte9 == rhs.byte9 &&
        lhs.byte10 == rhs.byte10 &&
        lhs.byte11 == rhs.byte11 &&
        lhs.byte12 == rhs.byte12 &&
        lhs.byte13 == rhs.byte13 &&
        lhs.byte14 == rhs.byte14 &&
        lhs.byte15 == rhs.byte15
}

private func queryInterface(_ self_: UnsafeMutableRawPointer?, _ iid: REFIID, _ ppv: UnsafeMutablePointer<LPVOID?>?) -> HRESULT {
    halLog("QueryInterface")
    guard let ppv = ppv else { return kHRESULTPointer }

    ppv.pointee = nil
    guard let self_ = self_ else { return kHRESULTPointer }

    if uuidBytesEqual(iid, kIUnknownUUIDBytes) {
        ppv.pointee = self_
        return kHRESULTOK
    }

    if uuidBytesEqual(iid, kAudioServerPlugInDriverInterfaceUUIDBytes) {
        guard let driverRef = gDriverRef else { return kHRESULTPointer }
        let driverInterface = UnsafeMutableRawPointer(driverRef)
        ppv.pointee = driverInterface

        if driverInterface != self_ {
            _ = addRef(driverInterface)
        }

        return kHRESULTOK
    }

    return kHRESULTNoInterface
}

private func addRef(_ self_: UnsafeMutableRawPointer?) -> ULONG {
    let newCount = OSAtomicIncrement32(&gRefCount)
    return ULONG(newCount)
}

private func release(_ self_: UnsafeMutableRawPointer?) -> ULONG {
    let newCount = OSAtomicDecrement32(&gRefCount)
    if newCount < 0 {
        _ = OSAtomicIncrement32(&gRefCount)
        return 0
    }
    return ULONG(newCount)
}

// MARK: - Driver Interface

private var gDriverInterface = AudioServerPlugInDriverInterface(
    _reserved: nil,
    QueryInterface: { s, i, p in queryInterface(s, i, p) },
    AddRef: { s in addRef(s) },
    Release: { s in release(s) },
    Initialize: { d, h in driverInitialize(d, h) },
    CreateDevice: { d, desc, c, id in driverCreateDevice(d, desc, c, id) },
    DestroyDevice: { d, id in driverDestroyDevice(d, id) },
    AddDeviceClient: { d, id, c in driverAddDeviceClient(d, id, c) },
    RemoveDeviceClient: { d, id, c in driverRemoveDeviceClient(d, id, c) },
    PerformDeviceConfigurationChange: { d, id, a, i in driverPerformDeviceConfigurationChange(d, id, a, i) },
    AbortDeviceConfigurationChange: { d, id, a, i in driverAbortDeviceConfigurationChange(d, id, a, i) },
    HasProperty: { d, o, p, a in driverHasProperty(d, o, p, a) },
    IsPropertySettable: { d, o, p, a, s in driverIsPropertySettable(d, o, p, a, s) },
    GetPropertyDataSize: { d, o, p, a, qs, q, os in driverGetPropertyDataSize(d, o, p, a, qs, q, os) },
    GetPropertyData: { d, o, p, a, qs, q, is_, os, od in driverGetPropertyData(d, o, p, a, qs, q, is_, os, od) },
    SetPropertyData: { d, o, p, a, qs, q, s, dt in driverSetPropertyData(d, o, p, a, qs, q, s, dt) },
    StartIO: { d, id, c in driverStartIO(d, id, c) },
    StopIO: { d, id, c in driverStopIO(d, id, c) },
    GetZeroTimeStamp: { d, id, c, st, ht, sd in driverGetZeroTimeStamp(d, id, c, st, ht, sd) },
    WillDoIOOperation: { d, id, c, op, w, ip in driverWillDoIOOperation(d, id, c, op, w, ip) },
    BeginIOOperation: { d, id, c, op, bs, ci in driverBeginIOOperation(d, id, c, op, bs, ci) },
    DoIOOperation: { d, id, sid, c, op, bs, ci, mb, sb in driverDoIOOperation(d, id, sid, c, op, bs, ci, mb, sb) },
    EndIOOperation: { d, id, c, op, bs, ci in driverEndIOOperation(d, id, c, op, bs, ci) }
)

// Stable global pointer to the interface struct
private var gDriverInterfacePtr: UnsafeMutablePointer<AudioServerPlugInDriverInterface>? = nil

// Stable global "pointer to pointer" - this is what CoreAudio expects as AudioServerPlugInDriverRef
// AudioServerPlugInDriverRef = const AudioServerPlugInDriverInterface**
// We need a stable memory location that contains the pointer to the interface
private var gDriverRef: UnsafeMutablePointer<UnsafeMutablePointer<AudioServerPlugInDriverInterface>?>? = nil

// MARK: - Factory Function

@_cdecl("SotFHALDriverFactory")
public func SotFHALDriverFactory(_ allocator: CFAllocator?, _ requestedTypeUUID: CFUUID?) -> UnsafeMutableRawPointer? {
    halLog("Factory called")

    // kAudioServerPlugInTypeUUID = 443ABAB8-E7B3-491A-B985-BEB9187030DB
    let expectedUUID = CFUUIDCreateFromString(nil, "443ABAB8-E7B3-491A-B985-BEB9187030DB" as CFString)
    guard let requestedTypeUUID = requestedTypeUUID, CFEqual(requestedTypeUUID, expectedUUID) else {
        halLog("Factory: wrong UUID")
        return nil
    }

    if gDriverRef == nil {
        // Allocate the interface struct
        gDriverInterfacePtr = UnsafeMutablePointer<AudioServerPlugInDriverInterface>.allocate(capacity: 1)
        gDriverInterfacePtr!.pointee = gDriverInterface

        // Allocate the pointer-to-pointer (AudioServerPlugInDriverRef)
        // This must be a stable memory location that persists for the lifetime of the driver
        gDriverRef = UnsafeMutablePointer<UnsafeMutablePointer<AudioServerPlugInDriverInterface>?>.allocate(capacity: 1)
        gDriverRef!.pointee = gDriverInterfacePtr
    }

    halLog("Factory returning interface at \(String(describing: gDriverRef))")
    // Return the stable pointer-to-pointer (not &gDriverInterfacePtr which is temporary!)
    return UnsafeMutableRawPointer(gDriverRef!)
}

#if SOTF_HAL_TESTING
// Exercise CoreAudio's property discovery path, including size/data agreement.
func testHALRecordingProperties() -> Bool {
    var unusedDriver: UnsafeMutablePointer<AudioServerPlugInDriverInterface>? = nil
    return withUnsafeMutablePointer(to: &unusedDriver) { driver in
        func property(_ object: AudioObjectID, _ selector: UInt32, _ scope: UInt32,
                      _ check: (UnsafeRawPointer, UInt32) -> Bool) -> Bool {
            var address = AudioObjectPropertyAddress(mSelector: selector, mScope: scope, mElement: 0)
            guard driverHasProperty(driver, object, 0, &address).boolValue else { return false }
            var size: UInt32 = 0
            guard driverGetPropertyDataSize(driver, object, 0, &address, 0, nil, &size) == noErr,
                  size > 0 else { return false }
            let bytes = UnsafeMutableRawPointer.allocate(byteCount: Int(size), alignment: 16)
            defer { bytes.deallocate() }
            var actual: UInt32 = 0
            return driverGetPropertyData(driver, object, 0, &address, 0, nil, size, &actual, bytes) == noErr
                && actual == size && check(UnsafeRawPointer(bytes), actual)
        }
        for (scope, expected) in [(kScope_Input, [kInputStreamObjectID]),
                                  (kScope_Output, [kOutputStreamObjectID]),
                                  (kScope_Global, [kInputStreamObjectID, kOutputStreamObjectID]),
                                  (kScope_Wildcard, [kInputStreamObjectID, kOutputStreamObjectID])] {
            guard property(kDeviceObjectID, kSelector_Streams, scope, { bytes, size in
                Array(UnsafeBufferPointer(start: bytes.assumingMemoryBound(to: AudioObjectID.self),
                                          count: Int(size) / MemoryLayout<AudioObjectID>.size)) == expected
            }) else { return false }
        }
        guard property(kDeviceObjectID, kSelector_OwnedObjects, kScope_Input, { bytes, size in
            size == 4 && bytes.load(as: AudioObjectID.self) == kInputStreamObjectID
        }), property(kDeviceObjectID, kSelector_CanBeDefault, kScope_Input, { bytes, _ in
            bytes.load(as: UInt32.self) == 1
        }), property(kInputStreamObjectID, kSelector_StreamDirection, kScope_Global, { bytes, _ in
            bytes.load(as: UInt32.self) == 1
        }) else { return false }
        for scope in [kScope_Input, kScope_Output] {
            guard property(kDeviceObjectID, kSelector_StreamConfig, scope, { bytes, _ in
                let buffers = bytes.load(as: AudioBufferList.self)
                return buffers.mNumberBuffers == 1
                    && buffers.mBuffers.mNumberChannels == DriverState.shared.activeConfiguration().channelCount
            }) else { return false }
        }
        for stream in [kInputStreamObjectID, kOutputStreamObjectID] {
            var physical = AudioObjectPropertyAddress(mSelector: kSelector_PhysicalFormat,
                                                       mScope: kScope_Global, mElement: 0)
            var settable = DarwinBoolean(true)
            guard driverIsPropertySettable(driver, stream, 0, &physical, &settable) == noErr,
                  !settable.boolValue else { return false }
            var requested = AudioStreamBasicDescription()
            requested.mSampleRate = 96_000
            requested.mChannelsPerFrame = 2
            let old = DriverState.shared.activeConfiguration()
            guard driverSetPropertyData(driver, stream, 0, &physical, 0, nil,
                UInt32(MemoryLayout<AudioStreamBasicDescription>.size), &requested)
                    == kAudioHardwareIllegalOperationError,
                  DriverState.shared.activeConfiguration() == old else { return false }
            guard property(stream, kSelector_VirtualFormat, kScope_Global, { bytes, _ in
                let format = bytes.load(as: AudioStreamBasicDescription.self)
                let config = DriverState.shared.activeConfiguration()
                return format.mChannelsPerFrame == config.channelCount && format.mSampleRate == config.sampleRate
            }) else { return false }
        }
        return true
    }
}

// Test-build access to the exact callback entry point; no installed driver needed.
func testInvokeHALCallback(write: Bool, frames: UInt32, main: UnsafeMutableRawPointer,
                           secondary: UnsafeMutableRawPointer? = nil) -> OSStatus {
    var unusedDriver: UnsafeMutablePointer<AudioServerPlugInDriverInterface>? = nil
    var cycle = AudioServerPlugInIOCycleInfo()
    return withUnsafeMutablePointer(to: &unusedDriver) { driver in
        withUnsafePointer(to: &cycle) { info in
            driverDoIOOperation(driver, kDeviceObjectID,
                write ? kOutputStreamObjectID : kInputStreamObjectID, 1,
                write ? kIOOperation_WriteMix : kIOOperation_ReadInput,
                frames, info, main, secondary)
        }
    }
}

func testHALZeroTimestampPeriod() -> UInt32 { kZeroTimeStampPeriod }

func testInvokeHALTimestamp() -> (status: OSStatus, sample: Float64, host: UInt64, seed: UInt64) {
    var unusedDriver: UnsafeMutablePointer<AudioServerPlugInDriverInterface>? = nil
    var sample: Float64 = 0
    var host: UInt64 = 0
    var seed: UInt64 = 0
    let status = withUnsafeMutablePointer(to: &unusedDriver) { driver in
        driverGetZeroTimeStamp(driver, kDeviceObjectID, 1, &sample, &host, &seed)
    }
    return (status, sample, host, seed)
}

extension DriverState {
    func testPrepareHALCallbackGeometry(sampleRate: UInt32, frames: UInt32, channels: UInt32) {
        commitActiveConfiguration(ActiveDriverConfiguration(sampleRate: Float64(sampleRate),
            bufferFrames: frames, channelCount: channels))
        sotf_atomic_store_u32(&callbackSessionEnabled, 1)
    }
}
#endif
