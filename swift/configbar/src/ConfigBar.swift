//
// SotF Systemwide Menu Bar Application
//
// A macOS menu bar app that controls the SotF Systemwide audio engine with:
// - Menu bar status icon with health tint, streaming background, and recording indicator
// - Configuration window for audio interfaces and plugin chains
// - Energy optimization (stops engine after 3s of silence)
// - Integration with src-audio daemon via Unix socket

import SwiftUI
import Cocoa
import CoreAudio
import ConfigBarModels

// MARK: - Audio Engine Client

/// Client for communicating with the sotf-daemon via Unix socket
class AudioEngineClient {
    private static let mutationQueue = DispatchQueue(
        label: "org.spinorama.sotf.configbar.daemon-mutations",
        qos: .userInitiated
    )
    // Status and metering share one serialized client. The daemon protocol
    // permits multiple JSON lines per connection; keeping this connection
    // alive avoids spawning a daemon thread for every 100 ms meter tick.
    private static let pollingQueue = DispatchQueue(
        label: "org.spinorama.sotf.configbar.daemon-polling",
        qos: .utility
    )
    private static let pollingClient = AudioEngineClient()
    /// Get the secure socket path (per-user directory)
    static func getSecureSocketPath() -> String {
        let environment = ProcessInfo.processInfo.environment
        if let overridePath = environment["SOTF_DAEMON_SOCKET_PATH"], !overridePath.isEmpty {
            return overridePath
        }
        if let runtimeDir = environment["SOTF_SYSTEMWIDE_RUNTIME_DIR"], !runtimeDir.isEmpty {
            return (runtimeDir as NSString).appendingPathComponent("daemon.sock")
        }

        // On macOS, TMPDIR is per-user and already secured
        if let tmpdir = environment["TMPDIR"], !tmpdir.isEmpty {
            return (tmpdir as NSString).appendingPathComponent("sotf-daemon.sock")
        }
        if let xdgRuntimeDir = environment["XDG_RUNTIME_DIR"], !xdgRuntimeDir.isEmpty {
            return (xdgRuntimeDir as NSString).appendingPathComponent("sotf-daemon.sock")
        }
        // Fallback to UID-based path
        return "/tmp/sotf-\(getuid())/daemon.sock"
    }

    /// The daemon owns one per-user socket. Do not fall back to the removed
    /// world-writable legacy path.
    private var socketPath: String {
        Self.getSecureSocketPath()
    }

    private var socketFD: Int32 = -1
    private(set) var lastCommandSucceeded = false

    enum AudioState: String {
        case idle = "Idle"
        case playing = "Playing"
        case recording = "Recording"
        case paused = "Paused"
        case stopped = "Stopped"
        case error = "Error"

        var iconColor: NSColor {
            switch self {
            case .recording:
                return .white
            case .error:
                return .black
            default:
                return .white
            }
        }

        var isStreaming: Bool {
            self == .playing || self == .recording
        }
    }

    struct Response: Codable {
        let success: Bool
        let data: [String: AnyCodable]?
        let error: String?
    }

    struct AnyCodable: Codable {
        let value: Any

        init(from decoder: Decoder) throws {
            let container = try decoder.singleValueContainer()
            if let intVal = try? container.decode(Int.self) {
                value = intVal
            } else if let doubleVal = try? container.decode(Double.self) {
                value = doubleVal
            } else if let stringVal = try? container.decode(String.self) {
                value = stringVal
            } else if let boolVal = try? container.decode(Bool.self) {
                value = boolVal
            } else if let arrayVal = try? container.decode([AnyCodable].self) {
                value = arrayVal.map { $0.value }
            } else if let dictVal = try? container.decode([String: AnyCodable].self) {
                value = dictVal.mapValues { $0.value }
            } else {
                value = NSNull()
            }
        }

        func encode(to encoder: Encoder) throws {
            var container = encoder.singleValueContainer()
            if let intVal = value as? Int {
                try container.encode(intVal)
            } else if let doubleVal = value as? Double {
                try container.encode(doubleVal)
            } else if let stringVal = value as? String {
                try container.encode(stringVal)
            } else if let boolVal = value as? Bool {
                try container.encode(boolVal)
            } else if let arrayVal = value as? [Any] {
                let codableArray = arrayVal.map { AnyCodable(wrapping: $0) }
                try container.encode(codableArray)
            } else if let dictVal = value as? [String: Any] {
                let codableDict = dictVal.mapValues { AnyCodable(wrapping: $0) }
                try container.encode(codableDict)
            } else if value is NSNull {
                try container.encodeNil()
            }
        }

        /// Initialize with a value to wrap
        init(wrapping value: Any) {
            self.value = value
        }
    }

    func connect() -> Bool {
        var metadata = stat()
        guard Darwin.lstat(socketPath, &metadata) == 0,
              (metadata.st_mode & S_IFMT) == S_IFSOCK else {
            print("Socket not found at \(socketPath)")
            return false
        }

        // Close existing connection if any
        if socketFD >= 0 {
            close(socketFD)
        }

        // Create Unix domain socket
        socketFD = socket(AF_UNIX, SOCK_STREAM, 0)
        guard socketFD >= 0 else {
            print("Failed to create socket")
            return false
        }
        guard ConfigBarIPC.suppressSigPipe(on: socketFD) else {
            print("Failed to configure daemon socket for recoverable broken pipes")
            closeConnection()
            return false
        }

        // Connect to daemon
        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)

        let maxSocketPathBytes = MemoryLayout.size(ofValue: addr.sun_path)
        guard !socketPath.utf8.contains(0),
              socketPath.utf8.count < maxSocketPathBytes else {
            print("Daemon socket path is too long or contains an embedded NUL: \(socketPath)")
            closeConnection()
            return false
        }

        let copiedPathLength = withUnsafeMutableBytes(of: &addr.sun_path) { pathBuffer -> Int in
            guard let baseAddress = pathBuffer.baseAddress else { return -1 }
            return socketPath.withCString { pathCString in
                Int(strlcpy(
                    baseAddress.assumingMemoryBound(to: CChar.self),
                    pathCString,
                    pathBuffer.count
                ))
            }
        }
        guard copiedPathLength == socketPath.utf8.count else {
            print("Failed to copy daemon socket path without truncation")
            closeConnection()
            return false
        }

        let connectResult = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockaddrPtr in
                Darwin.connect(socketFD, sockaddrPtr, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }

        if connectResult < 0 {
            print("Failed to connect to daemon: \(String(cString: strerror(errno)))")
            close(socketFD)
            socketFD = -1
            return false
        }

        return true
    }

    private func ensureConnected() -> Bool {
        socketFD >= 0 || connect()
    }

    private func closeConnection() {
        if socketFD >= 0 {
            close(socketFD)
            socketFD = -1
        }
    }

    deinit {
        closeConnection()
    }

    func sendCommand(_ command: [String: Any]) -> Response? {
        sendCommand(command, keepConnection: false)
    }

    /// Read and validate the per-session IPC capability token beside `socketPath`.
    /// Rejects symlinks, non-regular files, foreign owners, and oversized files.
    private static func readIpcToken(for socketPath: String) -> String? {
        let maxTokenBytes = 256
        let tokenPath = socketPath + ".token"
        var metadata = stat()
        guard Darwin.lstat(tokenPath, &metadata) == 0,
              (metadata.st_mode & S_IFMT) == S_IFREG,
              metadata.st_uid == getuid() || metadata.st_uid == 0,
              metadata.st_size >= 0,
              metadata.st_size <= off_t(maxTokenBytes) else {
            return nil
        }

        let fd = Darwin.open(tokenPath, O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC)
        guard fd >= 0 else {
            return nil
        }
        defer { Darwin.close(fd) }

        var openMeta = stat()
        guard Darwin.fstat(fd, &openMeta) == 0,
              (openMeta.st_mode & S_IFMT) == S_IFREG,
              openMeta.st_uid == getuid() || openMeta.st_uid == 0 else {
            return nil
        }

        var buffer = [UInt8](repeating: 0, count: maxTokenBytes + 1)
        var totalRead = 0
        while totalRead < buffer.count {
            let chunk = buffer.withUnsafeMutableBufferPointer { ptr -> Int in
                guard let base = ptr.baseAddress else { return -1 }
                return Darwin.read(fd, base.advanced(by: totalRead), ptr.count - totalRead)
            }
            if chunk > 0 {
                totalRead += chunk
            } else if chunk == 0 {
                break
            } else if errno == EINTR {
                continue
            } else {
                return nil
            }
        }
        guard totalRead > 0 && totalRead <= maxTokenBytes else {
            return nil
        }
        guard let text = String(bytes: buffer[0..<totalRead], encoding: .utf8) else {
            return nil
        }
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }

    private func sendCommand(
        _ command: [String: Any],
        keepConnection: Bool
    ) -> Response? {
        lastCommandSucceeded = false
        var payload = command
        if payload["auth_token"] == nil {
            guard let token = Self.readIpcToken(for: socketPath) else {
                print("Failed to read verified daemon IPC capability token")
                return nil
            }
            payload["auth_token"] = token
        }
        let connected = keepConnection ? ensureConnected() : connect()
        guard connected else {
            return nil
        }

        var persistentConnectionHealthy = false
        defer {
            // A persistent connection is retained only after a complete,
            // successfully decoded response. Any framing/IO failure forces a
            // reconnect for the next poll.
            if !keepConnection || !persistentConnectionHealthy {
                closeConnection()
            }
        }

        do {
            // Send command
            let jsonData = try JSONSerialization.data(withJSONObject: payload)
            guard let jsonString = String(data: jsonData, encoding: .utf8) else {
                print("Failed to encode daemon command as UTF-8")
                return nil
            }
            let jsonLine = jsonString + "\n"
            let commandBytes = [UInt8](jsonLine.utf8)

            guard ConfigBarIPC.writeAll(
                fd: socketFD,
                data: Data(commandBytes)
            ) else {
                print("Failed to send command: \(String(cString: strerror(errno)))")
                return nil
            }

            // Read response with buffered line-based parsing
            // TCP streams may fragment data, so we need to read until we find a newline
            var responseData = Data()
            var buffer = [UInt8](repeating: 0, count: 4096)
            let bufferCount = buffer.count
            let maxResponseSize = ConfigBarIPC.maximumResponseBytes(for: command)
            let responseTimeoutMicros = ConfigBarIPC.responseTimeoutMicros(for: command)

            // Set socket to non-blocking for timeout handling
            let flags = fcntl(socketFD, F_GETFL, 0)
            _ = fcntl(socketFD, F_SETFL, flags | O_NONBLOCK)

            let deadline = CFAbsoluteTimeGetCurrent() + Double(responseTimeoutMicros) / 1_000_000.0
            var lineFramer = ConfigBarLineFramer(maxLineBytes: maxResponseSize)

            while true {
                let remainingSeconds = deadline - CFAbsoluteTimeGetCurrent()
                if remainingSeconds <= 0 {
                    break
                }
                let bytesRead = buffer.withUnsafeMutableBufferPointer { bufferPtr in
                    Darwin.recv(socketFD, bufferPtr.baseAddress, bufferCount, 0)
                }

                if bytesRead > 0 {
                    do {
                        try lineFramer.append(Data(buffer[0..<bytesRead]))
                    } catch ConfigBarIPCError.lineTooLong {
                        print("Daemon response exceeded \(maxResponseSize) bytes without a complete JSON line")
                        return nil
                    }
                    if let line = lineFramer.nextLine() {
                        responseData = line
                        break
                    }
                } else if bytesRead == 0 {
                    // Connection closed by peer
                    break
                } else {
                    let err = errno
                    if err == EAGAIN || err == EWOULDBLOCK {
                        // Block reactively with poll() instead of usleep busy-waiting.
                        let timeoutMs = max(1, Int32(min(remainingSeconds * 1000.0, Double(Int32.max))))
                        var pfd = pollfd(fd: socketFD, events: Int16(POLLIN), revents: 0)
                        let ready = Darwin.poll(&pfd, 1, timeoutMs)
                        if ready == 0 {
                            break
                        } else if ready < 0 && errno != EINTR {
                            print("Failed to poll response: \(String(cString: strerror(errno)))")
                            return nil
                        }
                    } else if err == EINTR {
                        continue
                    } else {
                        // Real error
                        print("Failed to read response: \(String(cString: strerror(err)))")
                        return nil
                    }
                }
            }

            // Restore blocking mode
            _ = fcntl(socketFD, F_SETFL, flags)

            // The daemon uses newline framing, but accepting a complete JSON
            // response on an orderly EOF keeps the client tolerant of simple
            // test doubles and older daemon builds.
            if responseData.isEmpty {
                responseData = lineFramer.bufferedData
            }

            guard !responseData.isEmpty else {
                print("Empty response from daemon (timeout or connection closed)")
                return nil
            }

            let response = try JSONDecoder().decode(Response.self, from: responseData)
            lastCommandSucceeded = true
            persistentConnectionHealthy = true
            return response
        } catch {
            print("Failed to send command: \(error)")
        }

        return nil
    }

    private func sendPersistentCommand(_ command: [String: Any]) -> Response? {
        sendCommand(command, keepConnection: true)
    }

    /// Execute a mutating command off the UI thread and deliver its response
    /// on the main queue. Each operation gets its own client so the existing
    /// short-lived socket framing remains isolated while mutations are
    /// serialized in order.
    func sendCommandAsync(
        _ command: [String: Any],
        completion: @escaping (Response?) -> Void
    ) {
        let operationClient = AudioEngineClient()
        ConfigBarAsyncOperation.perform(on: Self.mutationQueue, work: {
            operationClient.sendCommand(command)
        }, completion: { response in
            completion(response)
        })
    }

    /// Execute a multi-step mutating daemon transaction on the shared serial
    /// mutation queue so rapid route/config switches run in strict FIFO order.
    static func performMutation<Result>(
        work: @escaping () -> Result,
        completion: @escaping (Result) -> Void
    ) {
        ConfigBarAsyncOperation.perform(
            on: mutationQueue,
            work: work,
            completion: completion
        )
    }

    struct Status {
        let generation: UInt64?
        let state: AudioState
        let volume: Float
        let muted: Bool
        let selectedDevice: String?
        let sampleRate: Int?
        let inputChannels: Int?
        let outputChannels: Int?
        let channels: Int?
        let playbackCallbackCount: Int?
        let playbackBufferFillPercent: Int?
        let playbackStreamErrorCount: Int?
        let playbackFramesReceived: Int?
        let playbackFramesWritten: Int?
        let playbackFramesDropped: Int?
        let playbackEffectiveSampleRate: Int?
        let captureActive: Bool?
        let halDriverReady: Bool?
        let routeProfileID: String?
        let routeDeviceUID: String?
        /// Error text when the daemon is latched in `pipeline_recovery`,
        /// nil while the pipeline is healthy.
        let pipelineRecovery: String?

        static let fallback = Status(
            generation: nil,
            state: .idle,
            volume: 1.0,
            muted: false,
            selectedDevice: nil,
            sampleRate: nil,
            inputChannels: nil,
            outputChannels: nil,
            channels: nil,
            playbackCallbackCount: nil,
            playbackBufferFillPercent: nil,
            playbackStreamErrorCount: nil,
            playbackFramesReceived: nil,
            playbackFramesWritten: nil,
            playbackFramesDropped: nil,
            playbackEffectiveSampleRate: nil,
            captureActive: nil,
            halDriverReady: nil,
            routeProfileID: nil,
            routeDeviceUID: nil,
            pipelineRecovery: nil
        )
    }


    func getStatus(reuseConnection: Bool = false) -> Status {
        // Configuration UI state must come from one daemon snapshot. The old
        // flat `status` response sampled a different instant than device,
        // plugin, and recovery state and made the toolbar reconcile partial
        // authorities locally.
        let command = ["command": "get_snapshot"]

        let response = reuseConnection
            ? sendPersistentCommand(command)
            : sendCommand(command)
        guard let response,
              response.success,
              let data = response.data else {
            return .fallback
        }

        let desired = data["desired"]?.value as? [String: Any] ?? [:]
        let applied = data["applied"]?.value as? [String: Any] ?? [:]
        let observed = data["observed"]?.value as? [String: Any] ?? [:]
        let engine = observed["engine"] as? [String: Any] ?? [:]
        let driver = observed["driver"] as? [String: Any] ?? [:]
        let transport = observed["transport"] as? [String: Any] ?? [:]
        // The HAL stream flag lives on the driver snapshot; fall back to the
        // transport alias so older daemons still drive the indicator.
        let captureActive = ConfigBarHALCaptureStatus.resolve(
            driver: driver,
            transport: transport
        )
        let halDriverReady = driver["driver_ready"] as? Bool
        let routeProfileID = applied["profile_id"] as? String
        let routeDeviceUID = applied["output_device_uid"] as? String
        let generation = uint64Value(data["generation"]?.value)
            ?? uint64Value(applied["generation"])

        let stateStr = engine["state"] as? String ?? "Idle"
        let state = AudioState(rawValue: stateStr) ?? .idle
        let volume = (engine["volume"] as? Double).map { Float($0) } ?? 1.0
        let muted = engine["muted"] as? Bool ?? false
        let selectedDevice = desired["output_device"] as? String
        let sampleRate = engine["sample_rate"] as? Int
        let inputChannels = desired["input_channels"] as? Int
        let outputChannels = desired["output_channels"] as? Int
        let channels = engine["channels"] as? Int
        let playbackCallbackCount = engine["playback_callback_count"] as? Int
        let playbackBufferFillPercent = engine["playback_buffer_fill_percent"] as? Int
        let playbackStreamErrorCount = engine["playback_stream_error_count"] as? Int
        let playbackFramesReceived = engine["playback_frames_received"] as? Int
        let playbackFramesWritten = engine["playback_frames_written"] as? Int
        let playbackFramesDropped = engine["playback_frames_dropped"] as? Int
        let playbackEffectiveSampleRate = engine["playback_effective_sample_rate"] as? Int
        let diagnostics = data["diagnostics"]?.value as? [String: Any] ?? [:]
        let pipelineRecovery = ConfigBarPipelineRecovery.error(fromDiagnostics: diagnostics)

        return Status(
            generation: generation,
            state: state,
            volume: volume,
            muted: muted,
            selectedDevice: selectedDevice,
            sampleRate: sampleRate,
            inputChannels: inputChannels,
            outputChannels: outputChannels,
            channels: channels,
            playbackCallbackCount: playbackCallbackCount,
            playbackBufferFillPercent: playbackBufferFillPercent,
            playbackStreamErrorCount: playbackStreamErrorCount,
            playbackFramesReceived: playbackFramesReceived,
            playbackFramesWritten: playbackFramesWritten,
            playbackFramesDropped: playbackFramesDropped,
            playbackEffectiveSampleRate: playbackEffectiveSampleRate,
            captureActive: captureActive,
            halDriverReady: halDriverReady,
            routeProfileID: routeProfileID,
            routeDeviceUID: routeDeviceUID,
            pipelineRecovery: pipelineRecovery
        )
    }

    /// Probe the daemon without assuming ownership of its process. A live
    /// launchd/debug daemon is adopted by the toolbar instead of being
    /// terminated and replaced.
    func isDaemonReachable() -> Bool {
        ConfigBarIPC.probeDaemon(socketPath: socketPath)
    }

    struct AudioDevice: Codable {
        let name: String
        let is_default: Bool
        let channels: Int?
        let sample_rate: Int?
        /// Stable CoreAudio persistent UID when resolvable. UIDs survive
        /// replugs and disambiguate same-model interfaces; nil falls back
        /// to name matching. Overlaid from the local CoreAudio scan because
        /// the daemon enumerates through the portable cpal layer.
        var uid: String? = nil
    }

    func listDevices() -> [AudioDevice] {
        let command = ["command": "list_devices"]

        guard let response = sendCommand(command),
              response.success,
              let data = response.data,
              let devicesArray = data["devices"]?.value as? [[String: Any]] else {
            return []
        }

        // Parse device objects
        var devices: [AudioDevice] = []
        for deviceDict in devicesArray {
            if let name = deviceDict["name"] as? String {
                let isDefault = deviceDict["is_default"] as? Bool ?? false
                let channels = deviceDict["channels"] as? Int
                let sampleRate = deviceDict["sample_rate"] as? Int

                devices.append(AudioDevice(
                    name: name,
                    is_default: isDefault,
                    channels: channels,
                    sample_rate: sampleRate,
                    uid: deviceDict["uid"] as? String
                ))
            }
        }

        return devices
    }

    func setDevice(_ device: String) -> Bool {
        let command: [String: Any] = ["command": "set_device", "device": device]
        return sendCommand(command)?.success ?? false
    }

    func setVolume(_ volume: Float) -> Bool {
        let command: [String: Any] = ["command": "set_volume", "volume": volume]
        return sendCommand(command)?.success ?? false
    }

    func play() -> Bool {
        let command = ["command": "play"]
        return sendCommand(command)?.success ?? false
    }

    func pause() -> Bool {
        let command = ["command": "pause"]
        return sendCommand(command)?.success ?? false
    }

    func stop() -> Bool {
        let command = ["command": "stop"]
        return sendCommand(command)?.success ?? false
    }

    /// Loudness metering data from the daemon
    struct LoudnessData {
        var momentary: Double = -60.0
        var shortTerm: Double = -60.0
        var integrated: Double = -60.0
        var peak: Double = 0.0
        var channelPeaks: [Double] = []
        var truePeaksDbtp: [Double] = []
        var correlationLR: Double? = nil
    }

    func getLoudness() -> LoudnessData? {
        let command = ["command": "get_loudness"]

        guard let response = sendCommand(command),
              response.success,
              let data = response.data else {
            return nil
        }

        var loudness = LoudnessData()
        loudness.momentary = numberValue(data["momentary"]?.value) ?? -60.0
        loudness.shortTerm = numberValue(data["short_term"]?.value) ?? -60.0
        loudness.integrated = numberValue(data["integrated"]?.value) ?? -60.0
        loudness.peak = numberValue(data["peak"]?.value) ?? 0.0
        loudness.channelPeaks = numberArrayValue(data["channel_peaks"]?.value)
        loudness.truePeaksDbtp = numberArrayValue(data["true_peaks_dbtp"]?.value)
        loudness.correlationLR = numberValue(data["correlation_lr"]?.value)

        return loudness
    }

    // MARK: - Metering Commands

    struct MeteringData {
        var generation: UInt64?
        var input: LoudnessData?
        var output: LoudnessData?
    }

    func getMetering(reuseConnection: Bool = false) -> MeteringData? {
        let command: [String: Any] = ["command": "get_metering"]

        let response = reuseConnection
            ? sendPersistentCommand(command)
            : sendCommand(command)
        guard let response,
              response.success,
              let data = response.data else {
            return nil
        }

        var metering = MeteringData()
        metering.generation = uint64Value(data["generation"]?.value)

        if let inputDict = data["input"]?.value as? [String: Any] {
            metering.input = parseLoudnessDict(inputDict)
        }
        if let outputDict = data["output"]?.value as? [String: Any] {
            metering.output = parseLoudnessDict(outputDict)
        }

        return metering
    }

    static func pollStatus(completion: @escaping (Status, Bool) -> Void) {
        pollingQueue.async {
            let status = pollingClient.getStatus(reuseConnection: true)
            let reachable = pollingClient.lastCommandSucceeded
            DispatchQueue.main.async {
                completion(status, reachable)
            }
        }
    }

    static func pollMetering(completion: @escaping (MeteringData?) -> Void) {
        pollingQueue.async {
            let metering = pollingClient.getMetering(reuseConnection: true)
            DispatchQueue.main.async {
                completion(metering)
            }
        }
    }

    /// Test-only lifecycle hook.  The polling client is intentionally
    /// process-global so status and metering share one socket in production;
    /// tests that swap the socket-path fixture must be able to close a
    /// connection left by an earlier case.
    static func resetPollingConnectionForTests() {
        pollingQueue.sync {
            pollingClient.closeConnection()
        }
    }

    private func parseLoudnessDict(_ dict: [String: Any]) -> LoudnessData {
        var loudness = LoudnessData()
        loudness.momentary = numberValue(dict["momentary"]) ?? -60.0
        loudness.shortTerm = numberValue(dict["short_term"]) ?? -60.0
        loudness.integrated = numberValue(dict["integrated"]) ?? -60.0
        loudness.peak = numberValue(dict["peak"]) ?? 0.0
        loudness.channelPeaks = numberArrayValue(dict["channel_peaks"])
        loudness.truePeaksDbtp = numberArrayValue(dict["true_peaks_dbtp"])
        loudness.correlationLR = numberValue(dict["correlation_lr"])

        return loudness
    }

    // MARK: - Plugin Management Commands

    /// Get the daemon-owned rack or graph artifact without flattening topology.
    func getPluginPipeline() -> PluginPipelineModel? {
        let command: [String: Any] = ["command": "get_plugins"]

        guard let response = sendCommand(command),
              response.success,
              let data = response.data else {
            return nil
        }

        let topology = PluginPipelineTopology(
            rawValue: data["topology"]?.value as? String ?? "rack"
        ) ?? .rack
        let plugins = (data["plugins"]?.value as? [Any] ?? [])
            .compactMap { $0 as? [String: Any] }
        let generation = numberValue(data["generation"]?.value).map(Int.init)

        var graphModel: PluginGraphModel?
        if topology == .graph,
           let graph = data["graph"]?.value as? [String: Any],
           let rawNodes = graph["nodes"] as? [Any],
           let rawEdges = graph["edges"] as? [Any] {
            let nodes = rawNodes.compactMap { raw -> PluginGraphNodeModel? in
                guard let node = raw as? [String: Any],
                      let id = numberValue(node["id"]).map(Int.init),
                      let pluginType = node["plugin_type"] as? String,
                      let inputChannels = numberValue(node["input_channels"]).map(Int.init)
                else {
                    return nil
                }
                return PluginGraphNodeModel(
                    id: id,
                    pluginType: pluginType,
                    parameters: node["parameters"] as? [String: Any] ?? [:],
                    inputChannels: inputChannels,
                    bypassed: node["bypassed"] as? Bool ?? false
                )
            }
            let edges = rawEdges.compactMap { raw -> PluginGraphEdgeModel? in
                guard let edge = raw as? [String: Any],
                      let fromNode = numberValue(edge["from_node"]).map(Int.init),
                      let toNode = numberValue(edge["to_node"]).map(Int.init)
                else {
                    return nil
                }
                return PluginGraphEdgeModel(fromNode: fromNode, toNode: toNode)
            }
            graphModel = PluginGraphModel(nodes: nodes, edges: edges)
        }

        return PluginPipelineModel(
            topology: topology,
            plugins: plugins,
            graph: graphModel,
            generation: generation
        )
    }

    /// Compatibility helper for rack-only callers.
    func getPlugins() -> [[String: Any]]? {
        guard let pipeline = getPluginPipeline(), pipeline.topology == .rack else {
            return nil
        }
        return pipeline.plugins
    }

    func loadPluginGraph(_ graph: PluginGraphModel, baseGeneration: Int?) -> Bool {
        var command: [String: Any] = [
            "command": "load_plugin_artifact",
            "artifact": ["graph": graph.artifact],
        ]
        if let baseGeneration {
            command["base_generation"] = baseGeneration
        }
        return sendCommand(command)?.success ?? false
    }

    /// Get available plugin types from daemon
    func getAvailablePlugins() -> [AvailablePlugin]? {
        let command: [String: Any] = ["command": "get_available_plugins"]

        guard let response = sendCommand(command),
              response.success,
              let data = response.data,
              let plugins = data["plugins"]?.value as? [Any] else {
            return nil
        }

        return plugins.compactMap { item -> AvailablePlugin? in
            guard let dict = item as? [String: Any],
                  let type_ = dict["type"] as? String,
                  let name = dict["name"] as? String,
                  let description = dict["description"] as? String,
                  let category = dict["category"] as? String,
                  let maturity = dict["maturity"] as? String else {
                return nil
            }
            let parameters = parsePluginParameterDescriptors(dict["parameters"])
            return AvailablePlugin(
                type_: type_,
                name: name,
                description: description,
                category: category,
                maturity: maturity,
                defaultParameters: dict["default_parameters"] as? [String: Any] ?? [:],
                parameters: parameters
            )
        }
    }

    private func parsePluginParameterDescriptors(_ raw: Any?) -> [PluginParameterDescriptor] {
        guard let items = raw as? [[String: Any]] else {
            return []
        }

        return items.compactMap { item in
            guard let key = item["key"] as? String,
                  let name = item["name"] as? String,
                  let type = item["type"] as? String else {
                return nil
            }

            let defaultDouble = numberValue(item["default"])

            return PluginParameterDescriptor(
                key: key,
                name: name,
                type: type,
                unit: item["unit"] as? String ?? "",
                group: item["group"] as? String ?? "General",
                doc: item["doc"] as? String ?? "",
                updateMode: item["update_mode"] as? String ?? "realtime",
                min: numberValue(item["min"]),
                max: numberValue(item["max"]),
                step: numberValue(item["step"]),
                defaultDouble: defaultDouble,
                defaultBool: item["default"] as? Bool,
                choices: item["choices"] as? [String],
                trueLabel: item["true_label"] as? String,
                falseLabel: item["false_label"] as? String
            )
        }
    }

    private func numberValue(_ raw: Any?) -> Double? {
        if let double = raw as? Double {
            return double
        }
        if let int = raw as? Int {
            return Double(int)
        }
        if let number = raw as? NSNumber {
            return number.doubleValue
        }
        if let string = raw as? String {
            return Double(string)
        }
        return nil
    }

    private func uint64Value(_ raw: Any?) -> UInt64? {
        if let value = raw as? UInt64 {
            return value
        }
        if let value = raw as? Int, value >= 0 {
            return UInt64(value)
        }
        if let value = raw as? NSNumber {
            let double = value.doubleValue
            guard double.isFinite, double >= 0, double.rounded() == double,
                  double <= Double(UInt64.max) else {
                return nil
            }
            return UInt64(double)
        }
        return nil
    }

    private func numberArrayValue(_ raw: Any?) -> [Double] {
        guard let values = raw as? [Any] else {
            return []
        }
        return values.compactMap(numberValue)
    }

    /// Add a plugin to the chain
    func addPlugin(type: String, parameters: [String: Any], index: Int?) -> Bool {
        var command: [String: Any] = [
            "command": "add_plugin",
            "plugin": [
                "plugin_type": type,
                "parameters": parameters,
            ] as [String: Any],
        ]
        if let idx = index {
            command["index"] = idx
        }
        return sendCommand(command)?.success ?? false
    }

    /// Remove a plugin by index
    func removePlugin(at index: Int) -> Bool {
        let command: [String: Any] = ["command": "remove_plugin", "index": index]
        return sendCommand(command)?.success ?? false
    }

    /// Update plugin parameters
    func updatePlugin(at index: Int, parameters: [String: Any]) -> Bool {
        let command: [String: Any] = [
            "command": "update_plugin",
            "index": index,
            "parameters": parameters,
        ]
        return sendCommand(command)?.success ?? false
    }

    /// Reorder plugins
    func reorderPlugins(order: [Int]) -> Bool {
        let command: [String: Any] = ["command": "reorder_plugins", "order": order]
        return sendCommand(command)?.success ?? false
    }

    // MARK: - Encryption Commands

    /// Encryption status from the daemon
    struct EncryptionStatusData {
        var enabled: Bool = false
        var fingerprint: String = ""
        var keyPath: String = ""
        var frameCount: UInt64 = 0
        var transportState: String = "unknown"
        var transportError: String? = nil
    }

    func setEncryption(enabled: Bool) -> Bool {
        let command: [String: Any] = ["command": "set_encryption", "enabled": enabled]
        return sendCommand(command)?.success ?? false
    }

    func getEncryptionStatus() -> EncryptionStatusData? {
        let command = ["command": "encryption_status"]

        guard let response = sendCommand(command),
              response.success,
              let data = response.data else {
            return nil
        }

        var status = EncryptionStatusData()
        status.enabled = data["enabled"]?.value as? Bool ?? false
        status.fingerprint = data["fingerprint"]?.value as? String ?? ""
        status.keyPath = data["key_path"]?.value as? String ?? ""
        status.frameCount = uint64Value(data["frame_count"]?.value) ?? 0
        status.transportState = data["transport_state"]?.value as? String ?? "unknown"
        status.transportError = data["transport_error"]?.value as? String

        return status
    }

    func rotateEncryptionKey() -> Bool {
        let command = ["command": "rotate_encryption_key"]
        return sendCommand(command)?.success ?? false
    }

    // MARK: - HAL Config Commands

    /// HAL configuration data from the daemon
    struct HalConfigData {
        var sampleRate: UInt32 = 48000
        var actualSampleRate: UInt32 = 48000
        var bufferFrames: UInt32 = 512
        var actualBufferFrames: UInt32 = 512
        var channelCount: UInt32 = 2
        var active: Bool = false
        var driverReady: Bool = false
        var configStatus: UInt32 = 0  // 0=pending, 1=accepted, 2=negotiated, 3=error
        var configSource: UInt32 = 0  // 1=HAL, 2=Daemon
        /// Daemon-supported rates for the picker; empty from older daemons.
        var supportedSampleRates: [UInt32] = []
    }

    /// Get HAL driver configuration
    func getHalConfig() -> HalConfigData? {
        let command = ["command": "get_hal_config"]

        guard let response = sendCommand(command),
              response.success,
              let data = response.data else {
            return nil
        }

        var config = HalConfigData()
        config.sampleRate = (data["sample_rate"]?.value as? Int).map { UInt32($0) } ?? 48000
        config.actualSampleRate = (data["actual_sample_rate"]?.value as? Int).map { UInt32($0) } ?? config.sampleRate
        config.bufferFrames = (data["buffer_frames"]?.value as? Int).map { UInt32($0) } ?? 512
        config.actualBufferFrames = (data["actual_buffer_frames"]?.value as? Int).map { UInt32($0) } ?? config.bufferFrames
        config.channelCount = (data["channel_count"]?.value as? Int).map { UInt32($0) } ?? 2
        config.active = data["active"]?.value as? Bool ?? false
        config.driverReady = data["driver_ready"]?.value as? Bool ?? false
        config.configStatus = (data["config_status"]?.value as? Int).map { UInt32($0) } ?? 0
        config.configSource = (data["config_source"]?.value as? Int).map { UInt32($0) } ?? 0
        if let rates = data["supported_sample_rates"]?.value as? [Int] {
            config.supportedSampleRates = rates.map { UInt32($0) }
        }

        return config
    }

    /// Set HAL driver sample rate
    func setSampleRate(_ rate: UInt32) -> Bool {
        let command: [String: Any] = ["command": "set_sample_rate", "rate": rate]
        return sendCommand(command)?.success ?? false
    }

    /// Set HAL driver buffer frames
    func setBufferFrames(_ frames: UInt32) -> Bool {
        let command: [String: Any] = ["command": "set_buffer_frames", "frames": frames]
        return sendCommand(command)?.success ?? false
    }

    // MARK: - Output Route & Profiles

    /// Atomically switch the output device and load that output's DSP
    /// profile in one pipeline transaction. An omitted profile resolves
    /// daemon-side (explicit assignment, then default).
    func setOutputRoute(
        device: String,
        uid: String?,
        inputChannels: Int?,
        outputChannels: Int?,
        profileID: String?,
        baseGeneration: UInt64?
    ) -> Response? {
        var command: [String: Any] = [
            "command": "set_output_route",
            "output_device": device,
        ]
        if let uid, !uid.trimmingCharacters(in: .whitespaces).isEmpty {
            command["output_device_uid"] = uid
        }
        if let inputChannels {
            command["input_channels"] = inputChannels
        }
        if let outputChannels {
            command["output_channels"] = outputChannels
        }
        if let profileID, !profileID.isEmpty {
            command["profile_id"] = profileID
        }
        // Route switches are pipeline mutations like apply_configuration:
        // without the generation the daemon cannot reject a switch racing
        // a concurrent chain edit, and the caller never learned it raced.
        if let baseGeneration {
            command["base_generation"] = baseGeneration
        }
        return sendCommand(command)
    }

    func getOutputProfiles() -> [String: Any]? {
        let command = ["command": "get_output_profiles"]
        guard let response = sendCommand(command),
              response.success,
              let data = response.data else {
            return nil
        }
        var result: [String: Any] = [:]
        result["profiles"] = data["profiles"]?.value
        result["assignments"] = data["assignments"]?.value
        result["current"] = data["current"]?.value
        result["generation"] = data["generation"]?.value
        return result
    }

    func setOutputProfile(_ profile: [String: Any]) -> Response? {
        sendCommand(["command": "set_output_profile", "profile": profile])
    }

    func deleteOutputProfile(_ profileID: String) -> Response? {
        sendCommand(["command": "delete_output_profile", "profile_id": profileID])
    }

    func assignOutputProfile(deviceUID: String?, deviceName: String, profileID: String) -> Response? {
        var command: [String: Any] = [
            "command": "assign_output_profile",
            "device_name": deviceName,
            "profile_id": profileID,
        ]
        if let deviceUID, !deviceUID.trimmingCharacters(in: .whitespaces).isEmpty {
            command["device_uid"] = deviceUID
        }
        return sendCommand(command)
    }
}

// MARK: - Daemon Manager

/// Manages the sotf_daemon process lifecycle
class DaemonManager {
    private var daemonProcess: Process?
    private var watchdogTimer: Timer?
    private let daemonPath: String
    private let shutdownLock = NSLock()
    private var shutdownRequested = false
    private var isShuttingDown: Bool {
        get {
            shutdownLock.lock()
            defer { shutdownLock.unlock() }
            return shutdownRequested
        }
        set {
            shutdownLock.lock()
            shutdownRequested = newValue
            shutdownLock.unlock()
        }
    }
    private var startupProbeInFlight = false
    private var restartRequested = false
    private var watchdogProbeInFlight = false
    private var consecutiveProbeFailures = 0
    private var consecutiveLatchedRecoveryProbes = 0
    private let lifecycleQueue = DispatchQueue(
        label: "org.spinorama.sotf.configbar.daemon-lifecycle",
        qos: .utility
    )
    private let launchctlRunner: (([String]) -> Bool)?

    /// Callback when daemon status changes
    var onStatusChange: ((Bool) -> Void)?

    private var logDirectoryURL: URL {
        let library = FileManager.default.urls(
            for: .libraryDirectory,
            in: .userDomainMask
        ).first ?? URL(fileURLWithPath: NSTemporaryDirectory())
        return library.appendingPathComponent("Logs/SotF")
    }

    private var daemonLogURL: URL {
        logDirectoryURL.appendingPathComponent("sotf-daemon.log")
    }

    private var configBarLogURL: URL {
        logDirectoryURL.appendingPathComponent("sotf-systemwide.log")
    }

    init(launchctlRunner: (([String]) -> Bool)? = nil) {
        self.launchctlRunner = launchctlRunner
        if let overridePath = ProcessInfo.processInfo.environment["SOTF_DAEMON_PATH"],
           FileManager.default.isExecutableFile(atPath: overridePath) {
            daemonPath = overridePath
            print("DaemonManager: Using daemon path from SOTF_DAEMON_PATH: \(daemonPath)")
            return
        }

        // Look for daemon in several locations (note: binary is named sotf-daemon with hyphen)
        let possiblePaths = [
            // In app bundle's Helpers directory
            Bundle.main.bundlePath + "/Contents/Helpers/sotf-daemon",
            // In same directory as the toolbar binary
            (Bundle.main.bundlePath as NSString).appendingPathComponent("sotf-daemon"),
            // One level up from bundle (e.g. running from within target/release/)
            (Bundle.main.bundlePath as NSString).deletingLastPathComponent + "/sotf-daemon",
            // System-wide installation
            "/usr/local/bin/sotf-daemon",
            // Development build (from project root)
            FileManager.default.currentDirectoryPath + "/target/release/sotf-daemon",
        ]

        daemonPath = possiblePaths.first { FileManager.default.isExecutableFile(atPath: $0) } ?? possiblePaths[0]
        print("DaemonManager: Using daemon path: \(daemonPath)")
    }

    /// Start the daemon if not already running
    func startDaemon() {
        guard !isShuttingDown else { return }

        // Check if already running (our managed process)
        if let process = daemonProcess, process.isRunning {
            print("DaemonManager: Daemon already running (PID: \(process.processIdentifier))")
            return
        }

        guard !startupProbeInFlight else { return }
        startupProbeInFlight = true

        // The probe is a bounded IPC operation. Keep it off the main thread
        // so startup and reconnect remain responsive while the daemon is
        // down or a stale socket is present.
        lifecycleQueue.async { [weak self] in
            let reachable = AudioEngineClient().isDaemonReachable()
            DispatchQueue.main.async {
                guard let self else { return }
                self.startupProbeInFlight = false
                guard !self.isShuttingDown else { return }

                // Adopt any live daemon, including one launched by launchd or
                // a developer. The toolbar must not kill processes it did not
                // start.
                if ConfigBarDaemonAdoption.shouldAdopt(
                    reachable: reachable,
                    managedProcessRunning: self.daemonProcess?.isRunning ?? false
                ) {
                    print("DaemonManager: Adopting existing live daemon")
                    self.onStatusChange?(true)
                    self.startWatchdog()
                    return
                }

                // A managed process may have become visible while the probe
                // was in flight. Do not launch a second daemon in that race.
                guard self.daemonProcess?.isRunning != true else { return }

                // Production daemons are owned by the
                // org.spinorama.sotf-daemon LaunchAgent. Bounce through
                // launchd first; spawning a child is a development/lab
                // fallback for when the agent is not registered.
                self.kickstartAgent { [weak self] started in
                    guard let self, !self.isShuttingDown else { return }
                    if started {
                        print("DaemonManager: Requested launchd kickstart for \(self.agentLabel)")
                        self.onStatusChange?(true)
                        self.startWatchdog()
                    } else {
                        self.launchDaemonInBackground()
                    }
                }
            }
        }
    }

    private var agentLabel: String { "org.spinorama.sotf-daemon" }

    /// Ask launchd to (re)start the daemon agent. Returns false when the
    /// agent is not registered in this gui session, so callers can fall back
    /// to managing a child process themselves.
    #if DEBUG
    func kickstartAgentForTesting(completion: @escaping (Bool) -> Void) {
        kickstartAgent(completion: completion)
    }
    #endif

    private func kickstartAgent(completion: @escaping (Bool) -> Void) {
        lifecycleQueue.async { [weak self] in
            guard let self else { return }
            let started = self.runLaunchctl([
                "kickstart", "-k", "gui/\(getuid())/\(self.agentLabel)"
            ])
            DispatchQueue.main.async {
                completion(started)
            }
        }
    }

    private func launchDaemonInBackground() {
        lifecycleQueue.async { [weak self] in
            self?.launchDaemon()
        }
    }

    private func runLaunchctl(_ arguments: [String]) -> Bool {
        if let launchctlRunner {
            return launchctlRunner(arguments)
        }
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/launchctl")
        process.arguments = arguments
        process.standardOutput = Pipe()
        process.standardError = Pipe()
        do {
            try process.run()
            process.waitUntilExit()
            return process.terminationStatus == 0
        } catch {
            return false
        }
    }

    /// Development/lab fallback: spawn the daemon as a child process. Used
    /// only when the org.spinorama.sotf-daemon LaunchAgent is not registered
    /// (for example SOTF_DAEMON_PATH override runs).
    private func launchDaemon() {
        guard !isShuttingDown else { return }

        // Check if daemon exists
        guard FileManager.default.isExecutableFile(atPath: daemonPath) else {
            print("DaemonManager: Daemon not found at \(daemonPath)")
            DispatchQueue.main.async { [weak self] in
                self?.onStatusChange?(false)
            }
            return
        }

        print("DaemonManager: Starting daemon...")

        let process = Process()
        process.executableURL = URL(fileURLWithPath: daemonPath)
        process.arguments = []

        // Redirect output to log file. Append to any existing log instead of
        // truncating it so a previous run's history survives a restart.
        let appSupportDir = daemonLogURL.deletingLastPathComponent()
        try? FileManager.default.createDirectory(at: appSupportDir, withIntermediateDirectories: true)
        let logPath = daemonLogURL.path
        if !FileManager.default.fileExists(atPath: logPath) {
            FileManager.default.createFile(atPath: logPath, contents: nil)
        }
        let logHandle = FileHandle(forWritingAtPath: logPath)
        logHandle?.seekToEndOfFile()
        process.standardOutput = logHandle
        process.standardError = logHandle
        process.environment = ProcessInfo.processInfo.environment.merging(["RUST_LOG": "info"]) { _, new in new }

        // Handle daemon termination
        process.terminationHandler = { [weak self] proc in
            DispatchQueue.main.async {
                print("DaemonManager: Daemon terminated with status \(proc.terminationStatus)")
                self?.daemonProcess = nil
                self?.onStatusChange?(false)

                let shouldRestart = self?.restartRequested == true
                    || (!(self?.isShuttingDown ?? true) && proc.terminationStatus != 0)
                self?.restartRequested = false
                if shouldRestart && !(self?.isShuttingDown ?? true) {
                    print("DaemonManager: Restarting daemon in 2 seconds...")
                    DispatchQueue.main.asyncAfter(deadline: .now() + 2.0) {
                        self?.startDaemon()
                    }
                }
            }
        }

        do {
            try process.run()
            print("DaemonManager: Daemon started (PID: \(process.processIdentifier))")
            DispatchQueue.main.async { [weak self] in
                guard let self, !self.isShuttingDown else { return }
                self.daemonProcess = process
                self.onStatusChange?(true)
                self.startWatchdog()
            }
        } catch {
            print("DaemonManager: Failed to start daemon: \(error)")
            DispatchQueue.main.async { [weak self] in
                self?.onStatusChange?(false)
            }
        }
    }

    /// Restart the daemon after an outage. Production daemons are owned by
    /// the org.spinorama.sotf-daemon LaunchAgent, so the preferred action is
    /// a launchd kickstart. A child spawned by this manager (development
    /// fallback) is restarted through its termination handler.
    func restartDaemon() {
        isShuttingDown = false
        stopWatchdog()

        if daemonProcess?.isRunning != true {
            kickstartAgent { [weak self] started in
                guard let self, !self.isShuttingDown else { return }
                if started {
                    print("DaemonManager: Restart via launchd kickstart for \(self.agentLabel)")
                    self.startWatchdog()
                } else {
                    self.launchDaemonInBackground()
                }
            }
            return
        }

        restartRequested = true

        guard let process = daemonProcess, process.isRunning else {
            restartRequested = false
            startDaemon()
            return
        }

        lifecycleQueue.async {
            process.terminate()
        }
        lifecycleQueue.asyncAfter(deadline: .now() + 1.0) {
            if process.isRunning {
                print("DaemonManager: Restart did not exit after SIGTERM; sending SIGINT fallback...")
                process.interrupt()
            }
        }
    }

    /// Open the daemon log in the user's configured application.
    func openDaemonLog() {
        NSWorkspace.shared.open(daemonLogURL)
    }

    /// Open ConfigBar's launchd stdout log in the user's configured application.
    func openConfigBarLog() {
        NSWorkspace.shared.open(configBarLogURL)
    }

    /// A Configbar can adopt a daemon owned by launchd or a developer. In
    /// that case it cannot safely send termination to the process, so the
    /// outage action is a reconnect/probe rather than a claimed restart.
    var restartActionTitle: String {
        daemonProcess?.isRunning == true ? "Restart" : "Reconnect"
    }

    /// Stop managing the daemon without terminating it. Systemwide audio
    /// processing outlives the menu bar app by design: production daemons
    /// are owned by the org.spinorama.sotf-daemon LaunchAgent, and a child
    /// spawned by the development fallback is intentionally left running so
    /// quitting Configbar never cuts systemwide audio.
    func stopDaemon() {
        print("DaemonManager: Releasing daemon ownership (daemon keeps running)")
        isShuttingDown = true
        stopWatchdog()
        daemonProcess = nil
    }

    /// Check if daemon is running
    var isDaemonRunning: Bool {
        return daemonProcess?.isRunning ?? false
    }

    /// Start watchdog timer to monitor daemon health. The watchdog probes
    /// IPC health instead of only checking process liveness, so a hung
    /// daemon that still holds the socket is detected and restarted too.
    private func startWatchdog() {
        stopWatchdog()

        watchdogTimer = Timer.scheduledTimer(withTimeInterval: 5.0, repeats: true) { [weak self] _ in
            guard let self = self, !self.isShuttingDown else { return }
            guard self.watchdogProbeInFlight == false else { return }
            self.watchdogProbeInFlight = true

            DispatchQueue.global(qos: .utility).async { [weak self] in
                let client = AudioEngineClient()
                let reachable = client.isDaemonReachable()
                // Reachable is not healthy: after a failed cold start the
                // daemon answers IPC but sits latched in pipeline_recovery
                // until a daemon restart or a successful apply clears it.
                let recovery = reachable
                    ? client.getStatus(reuseConnection: false).pipelineRecovery
                    : nil
                DispatchQueue.main.async {
                    guard let self else { return }
                    self.watchdogProbeInFlight = false
                    guard !self.isShuttingDown else { return }

                    if reachable {
                        self.consecutiveProbeFailures = 0
                        if let recovery {
                            self.consecutiveLatchedRecoveryProbes += 1
                            if ConfigBarDaemonWatchdog.shouldEscalateRecovery(
                                consecutiveLatchedProbes: self.consecutiveLatchedRecoveryProbes
                            ) {
                                print("DaemonManager: Watchdog detected latched pipeline recovery (\(recovery)), restarting daemon...")
                                self.consecutiveLatchedRecoveryProbes = 0
                                self.restartDaemon()
                            }
                        } else {
                            self.consecutiveLatchedRecoveryProbes = 0
                        }
                        return
                    }

                    self.consecutiveLatchedRecoveryProbes = 0
                    self.consecutiveProbeFailures += 1
                    // Two consecutive failures mean the daemon is either
                    // gone or wedged; startDaemon() re-probes before acting.
                    if ConfigBarDaemonWatchdog.shouldRestart(consecutiveFailures: self.consecutiveProbeFailures) {
                        print("DaemonManager: Watchdog detected unreachable daemon, restarting...")
                        self.consecutiveProbeFailures = 0
                        self.startDaemon()
                    }
                }
            }
        }
    }

    /// Stop watchdog timer
    private func stopWatchdog() {
        watchdogTimer?.invalidate()
        watchdogTimer = nil
    }

    deinit {
        stopWatchdog()
    }
}

// MARK: - Status Bar Controller

/// The configuration window belongs to the accessory status-bar app. Command-W
/// should dismiss the panel while leaving the app and its daemon manager alive.
private final class ConfigurationWindow: NSWindow {
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        let modifiers = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
        if ConfigBarWindowPolicy.shouldDismissCommandW(
            hasCommandModifier: modifiers == .command,
            charactersIgnoringModifiers: event.charactersIgnoringModifiers
        ) {
            close()
            return true
        }
        return super.performKeyEquivalent(with: event)
    }
}

public class StatusBarController: NSObject, ObservableObject {
    private var statusItem: NSStatusItem!
    @Published var currentState: AudioEngineClient.AudioState = .idle
    @Published var showingWindow = false
    private var configWindow: NSWindow?
    private static let recordingDotLayerName = "SotFRecordingDotLayer"

    private let client = AudioEngineClient()
    private var monitorTimer: Timer?
    private var statusRequestInFlight = false

    // Daemon management
    private let daemonManager = DaemonManager()
    @Published var daemonRunning = false
    private var latestCaptureActive: Bool = false
    private var latestHalDriverReady: Bool? = nil
    private var latestMuted: Bool = false
    private var latestPipelineRecovery: String? = nil
    private var systemOutputIsSotF: Bool = true
    private var currentSystemOutputName: String = ""

    public override init() {
        super.init()

        statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)

        if let button = statusItem.button {
            button.image = makeMenuBarIcon()
            button.imagePosition = .imageOnly
            button.toolTip = "SotF Audio Engine"
            button.wantsLayer = true
        }

        // Create menu for the status item
        let menu = NSMenu()

        let configItem = NSMenuItem(title: "Configure...", action: #selector(openConfiguration), keyEquivalent: ",")
        configItem.target = self
        menu.addItem(configItem)

        let routeItem = NSMenuItem(
            title: "⚠️ Route System Audio Through SotF",
            action: #selector(routeSystemAudioToSotF),
            keyEquivalent: ""
        )
        routeItem.tag = 103
        routeItem.target = self
        routeItem.isHidden = true
        menu.addItem(routeItem)

        menu.addItem(NSMenuItem.separator())

        let daemonStatusItem = NSMenuItem(title: "Daemon: Starting...", action: nil, keyEquivalent: "")
        daemonStatusItem.tag = 102
        menu.addItem(daemonStatusItem)

        let statusMenuItem = NSMenuItem(title: "Status: Idle", action: nil, keyEquivalent: "")
        statusMenuItem.tag = 100  // Tag for updating later
        menu.addItem(statusMenuItem)

        menu.addItem(NSMenuItem.separator())

        // HAL Driver status
        let halStatusItem = NSMenuItem(title: "HAL Driver: " + (isHALDriverInstalled() ? "✓ Installed" : "✗ Not Installed"), action: nil, keyEquivalent: "")
        halStatusItem.tag = 101
        menu.addItem(halStatusItem)

        menu.addItem(NSMenuItem.separator())

        let quitItem = NSMenuItem(title: "Quit", action: #selector(quitApp), keyEquivalent: "q")
        quitItem.target = self
        menu.addItem(quitItem)

        statusItem.menu = menu

        // Setup daemon status callback
        daemonManager.onStatusChange = { [weak self] running in
            self?.daemonRunning = running
            self?.updateDaemonStatus()
            if running {
                // The shared polling client reconnects lazily after startup.
            }
        }

        // Start daemon automatically
        daemonManager.startDaemon()

        // Start monitoring
        startMonitoring()

        updateIcon()

        print("StatusBarController initialized with menu")
    }

    private func updateDaemonStatus() {
        if let menu = statusItem.menu,
           let item = menu.item(withTag: 102) {
            item.title = daemonRunning ? "Daemon: ✓ Running" : "Daemon: ✗ Not Running"
        }
        updateIcon()
    }

    @objc func openConfiguration() {
        showConfigWindow()
    }

    @objc func routeSystemAudioToSotF() {
        if Self.setSystemDefaultOutputToSotF() {
            systemOutputIsSotF = true
            updateRoutingMenuAndIcon()
        }
    }

    static func querySystemDefaultOutput() -> (isSotF: Bool, name: String) {
        var addr = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyDefaultOutputDevice,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        var deviceID = AudioDeviceID(0)
        var size = UInt32(MemoryLayout<AudioDeviceID>.size)
        guard AudioObjectGetPropertyData(
            AudioObjectID(kAudioObjectSystemObject),
            &addr, 0, nil, &size, &deviceID
        ) == noErr, deviceID != 0 else {
            return (true, "")
        }

        var uidUnmanaged: Unmanaged<CFString>?
        var uidSize = UInt32(MemoryLayout<Unmanaged<CFString>?>.size)
        var uidAddr = AudioObjectPropertyAddress(
            mSelector: kAudioDevicePropertyDeviceUID,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        let uid: String
        if AudioObjectGetPropertyData(deviceID, &uidAddr, 0, nil, &uidSize, &uidUnmanaged) == noErr,
           let cfUid = uidUnmanaged?.takeRetainedValue() {
            uid = cfUid as String
        } else {
            uid = ""
        }

        var nameUnmanaged: Unmanaged<CFString>?
        var nameSize = UInt32(MemoryLayout<Unmanaged<CFString>?>.size)
        var nameAddr = AudioObjectPropertyAddress(
            mSelector: kAudioDevicePropertyDeviceNameCFString,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        let name: String
        if AudioObjectGetPropertyData(deviceID, &nameAddr, 0, nil, &nameSize, &nameUnmanaged) == noErr,
           let cfName = nameUnmanaged?.takeRetainedValue() {
            name = cfName as String
        } else {
            name = ""
        }

        let isSotF = uid == "SotFVirtualAudioDevice_UID" || name.localizedCaseInsensitiveContains("SotF")
        return (isSotF, name)
    }

    @discardableResult
    static func setSystemDefaultOutputToSotF() -> Bool {
        var propAddr = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyDevices,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        var dataSize: UInt32 = 0
        guard AudioObjectGetPropertyDataSize(
            AudioObjectID(kAudioObjectSystemObject), &propAddr, 0, nil, &dataSize
        ) == noErr, dataSize > 0 else { return false }

        let count = Int(dataSize) / MemoryLayout<AudioDeviceID>.size
        var deviceIDs = [AudioDeviceID](repeating: 0, count: count)
        guard AudioObjectGetPropertyData(
            AudioObjectID(kAudioObjectSystemObject), &propAddr, 0, nil, &dataSize, &deviceIDs
        ) == noErr else { return false }

        var uidAddr = AudioObjectPropertyAddress(
            mSelector: kAudioDevicePropertyDeviceUID,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        for var devID in deviceIDs {
            var uidUnmanaged: Unmanaged<CFString>?
            var uidSize = UInt32(MemoryLayout<Unmanaged<CFString>?>.size)
            if AudioObjectGetPropertyData(devID, &uidAddr, 0, nil, &uidSize, &uidUnmanaged) == noErr,
               let cfUid = uidUnmanaged?.takeRetainedValue(), (cfUid as String) == "SotFVirtualAudioDevice_UID" {
                var defaultAddr = AudioObjectPropertyAddress(
                    mSelector: kAudioHardwarePropertyDefaultOutputDevice,
                    mScope: kAudioObjectPropertyScopeGlobal,
                    mElement: kAudioObjectPropertyElementMain
                )
                let setSize = UInt32(MemoryLayout<AudioDeviceID>.size)
                return AudioObjectSetPropertyData(
                    AudioObjectID(kAudioObjectSystemObject),
                    &defaultAddr, 0, nil, setSize, &devID
                ) == noErr
            }
        }
        return false
    }

    @objc func quitApp() {
        NSApplication.shared.terminate(nil)
    }

    // MARK: - HAL Driver Management

    private let halDriverPath = "/Library/Audio/Plug-Ins/HAL/SotFHAL.driver"

    func isHALDriverInstalled() -> Bool {
        // Check for current driver or legacy driver
        return FileManager.default.fileExists(atPath: halDriverPath) ||
               FileManager.default.fileExists(atPath: "/Library/Audio/Plug-Ins/HAL/sotf.driver")
    }

    private func updateHALDriverStatus() {
        if let menu = statusItem.menu,
           let halStatusItem = menu.item(withTag: 101) {
            if !isHALDriverInstalled() {
                halStatusItem.title = "HAL Driver: ✗ Not Installed"
            } else if latestHalDriverReady == true {
                halStatusItem.title = "HAL Driver: ✓ Active"
            } else if daemonRunning && latestHalDriverReady == false {
                halStatusItem.title = "HAL Driver: ⚠️ Installed (Not Ready)"
            } else {
                halStatusItem.title = "HAL Driver: ✓ Installed"
            }
        }
    }

    /// Load the menu bar icon from the bundled PNG assets so updates to
    /// crates/systemwide/crates/daemon/configbar/assets/* propagate without
    /// editing Swift. Combines the 1x and @2x reps into a single template
    /// NSImage; AppKit picks the correct rep for the screen and tints it
    /// for the menu bar appearance.
    private func makeMenuBarIcon() -> NSImage {
        let logicalSize = NSSize(width: 22, height: 22)
        let image = NSImage(size: logicalSize)

        let bundle = Bundle.main
        let names: [(String, String)] = [
            ("icon_22", "png"),
            ("icon_22@2x", "png"),
        ]

        var added = 0
        for (name, ext) in names {
            guard
                let path = bundle.path(forResource: name, ofType: ext),
                let data = try? Data(contentsOf: URL(fileURLWithPath: path)),
                let rep = NSBitmapImageRep(data: data)
            else {
                continue
            }
            // Logical (point) size stays 22x22 for both reps; the @2x rep
            // keeps its 44x44 pixel backing because pixelsWide/pixelsHigh
            // are inferred from the file.
            rep.size = logicalSize
            image.addRepresentation(rep)
            added += 1
        }

        if added == 0 {
            // Asset files missing — fall back to a system symbol so the
            // status item still has something visible.
            if let fallback = NSImage(
                systemSymbolName: "headphones",
                accessibilityDescription: "SotF"
            ) {
                fallback.isTemplate = true
                return fallback
            }
        }

        image.isTemplate = true
        return image
    }

    func startMonitoring() {
        monitorTimer = Timer.scheduledTimer(withTimeInterval: 1.5, repeats: true) { [weak self] _ in
            self?.updateStatus()
        }
    }

    public func stopMonitoring() {
        monitorTimer?.invalidate()
        monitorTimer = nil
    }

    public func stopDaemon() {
        daemonManager.stopDaemon()
    }

    private func updateStatus() {
        guard !statusRequestInFlight else { return }
        statusRequestInFlight = true
        // The HAL Driver menu item used to be computed once at launch and
        // never refreshed (its updater had no call sites).
        updateHALDriverStatus()

        let systemOut = Self.querySystemDefaultOutput()
        self.systemOutputIsSotF = systemOut.isSotF
        self.currentSystemOutputName = systemOut.name

        AudioEngineClient.pollStatus { [weak self] status, reachable in
            guard let self = self else { return }
            self.statusRequestInFlight = false
            let reachabilityChanged = self.daemonRunning != reachable
            self.daemonRunning = reachable
            self.currentState = status.state
            self.latestCaptureActive = status.captureActive ?? false
            self.latestHalDriverReady = status.halDriverReady
            self.latestMuted = status.muted
            self.latestPipelineRecovery = status.pipelineRecovery

            if reachabilityChanged {
                self.updateDaemonStatus()
            }
            self.updateHALDriverStatus()
            self.updateRoutingMenuAndIcon()
        }
    }

    private func updateRoutingMenuAndIcon() {
        if let menu = self.statusItem.menu {
            if let routeItem = menu.item(withTag: 103) {
                routeItem.isHidden = !daemonRunning || systemOutputIsSotF
                if !currentSystemOutputName.isEmpty {
                    routeItem.title = "⚠️ Route System Audio Through SotF (currently: \(currentSystemOutputName))"
                } else {
                    routeItem.title = "⚠️ Route System Audio Through SotF"
                }
            }
            if let statusMenuItem = menu.item(withTag: 100) {
                if !daemonRunning {
                    statusMenuItem.title = "Status: ✗ Offline"
                } else if let recovery = latestPipelineRecovery {
                    statusMenuItem.title = "Status: ⛔ Fault (\(recovery))"
                } else if latestHalDriverReady == false {
                    statusMenuItem.title = "Status: ⛔ HAL Driver Not Ready"
                } else if !systemOutputIsSotF {
                    statusMenuItem.title = "Status: ⚠️ Bypassed (macOS output ≠ SotF)"
                } else if latestMuted {
                    statusMenuItem.title = "Status: 🔇 Muted"
                } else if currentState == .playing && latestCaptureActive {
                    statusMenuItem.title = "Status: ● Processing System Audio"
                } else if currentState == .playing {
                    statusMenuItem.title = "Status: ◐ Ready (Standby)"
                } else {
                    statusMenuItem.title = "Status: \(currentState.rawValue)"
                }
            }
        }
        updateIcon()
    }

    private func updateIcon() {
        guard let button = statusItem.button else { return }

        let fault = !daemonRunning
            || currentState == .error
            || latestPipelineRecovery != nil
            || latestHalDriverReady == false
        let attention = !fault && (!systemOutputIsSotF || latestMuted)
        let pillAppearance = ConfigBarMenuBarPillAppearance.resolve(
            isPlaying: currentState == .playing,
            isRecording: currentState == .recording,
            hasIssue: fault || attention
        )

        button.wantsLayer = true
        if let layer = button.layer {
            layer.cornerRadius = 5
            layer.masksToBounds = false
            if fault {
                layer.backgroundColor = NSColor.systemRed.withAlphaComponent(0.75).cgColor
                button.toolTip = !daemonRunning
                    ? "SotF Audio Engine: Offline"
                    : "SotF Audio Engine: Fault — \(latestPipelineRecovery ?? "HAL driver not ready")"
            } else if attention {
                layer.backgroundColor = NSColor.systemYellow.withAlphaComponent(0.65).cgColor
                button.toolTip = !systemOutputIsSotF
                    ? "SotF Audio Engine: Bypassed (macOS output is \(currentSystemOutputName))"
                    : "SotF Audio Engine: Muted"
            } else {
                switch pillAppearance {
                case .playing:
                    layer.backgroundColor = latestCaptureActive
                        ? NSColor.systemGreen.cgColor
                        : NSColor.systemGreen.withAlphaComponent(0.45).cgColor
                    button.toolTip = latestCaptureActive
                        ? "SotF Audio Engine: Processing System Audio"
                        : "SotF Audio Engine: Ready (Standby)"
                case .recording:
                    layer.backgroundColor = NSColor.systemOrange.cgColor
                    button.toolTip = "SotF Audio Engine: Recording"
                case .transparent:
                    layer.backgroundColor = NSColor.clear.cgColor
                    button.toolTip = "SotF Audio Engine: \(currentState.rawValue)"
                }
            }
        }

        setRecordingDotVisible(currentState == .recording && !fault && !attention, on: button)
    }

    private func setRecordingDotVisible(_ visible: Bool, on button: NSStatusBarButton) {
        button.wantsLayer = true
        guard let layer = button.layer else { return }

        if !visible {
            layer.sublayers?.removeAll { $0.name == Self.recordingDotLayerName }
            return
        }

        let dotSize: CGFloat = 6
        let margin: CGFloat = 2
        let dot = layer.sublayers?.first { $0.name == Self.recordingDotLayerName } ?? CALayer()
        dot.name = Self.recordingDotLayerName
        dot.backgroundColor = NSColor.systemOrange.cgColor
        dot.cornerRadius = dotSize / 2
        dot.masksToBounds = true
        dot.frame = CGRect(
            x: max(margin, button.bounds.maxX - dotSize - margin),
            y: margin,
            width: dotSize,
            height: dotSize
        )

        if dot.superlayer == nil {
            layer.addSublayer(dot)
        }
    }

    private func showConfigWindow() {
        // If window already exists, just bring it to front
        if let existingWindow = configWindow, existingWindow.isVisible {
            existingWindow.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps: true)
            return
        }

        let window = ConfigurationWindow(
            contentRect: NSRect(x: 0, y: 0, width: 800, height: 700),
            styleMask: [.titled, .closable, .resizable, .miniaturizable],
            backing: .buffered,
            defer: false
        )

        window.title = "SotF Systemwide Configuration"
        window.setFrameAutosaveName("SotFSystemwideConfiguration")
        window.isRestorable = true
        if !window.setFrameUsingName("SotFSystemwideConfiguration") {
            window.center()
        }
        window.minSize = NSSize(width: 800, height: 500)

        // IMPORTANT: Don't release window when closed, just hide it
        // This prevents the app from quitting when the window is closed
        window.isReleasedWhenClosed = false

        let contentView = ConfigurationView(
            client: client,
            onClose: { [weak window] in
                window?.close()
            },
            onRestartDaemon: { [weak self] in
                self?.daemonManager.restartDaemon()
            },
            restartActionTitle: { [weak self] in
                self?.daemonManager.restartActionTitle ?? "Reconnect"
            },
            onViewDaemonLog: { [weak self] in
                self?.daemonManager.openDaemonLog()
            },
            onViewConfigBarLog: { [weak self] in
                self?.daemonManager.openConfigBarLog()
            }
        )

        window.contentView = NSHostingView(rootView: contentView)
        window.makeKeyAndOrderFront(nil)

        // Store reference to window
        configWindow = window
        showingWindow = true

        // Bring app to front
        NSApp.activate(ignoringOtherApps: true)
    }
}

// MARK: - Level Meter View

/// Converts dB value to a normalized position (0.0 to 1.0) with non-linear scaling
/// Emphasizes the upper range (closer to 0dB) where most action happens
func dbToPosition(_ db: Double) -> Double {
    // Non-linear mapping: -60dB = 0%, -30dB = 33%, -10dB = 66%, 0dB = 100%
    if db <= -60.0 { return 0.0 }
    if db <= -30.0 { return ((db + 60.0) / 30.0) * 0.33 }
    if db <= -10.0 { return 0.33 + ((db + 30.0) / 20.0) * 0.33 }
    return min(1.0, 0.66 + ((db + 10.0) / 10.0) * 0.34)
}

private func linearPeakToDb(_ level: Double) -> Double {
    guard level.isFinite, level > 0.00001 else {
        return -60.0
    }
    return 20.0 * log10(level)
}

private func lufsToPosition(_ lufs: Double) -> Double {
    guard lufs.isFinite else {
        return 0.0
    }
    let normalized = min(max((lufs + 60.0) / 60.0, 0.0), 1.0)
    return normalized * normalized
}

/// Single channel GPUI-style level meter bar with segmented fill and peak hold.
struct LevelMeterBar: View {
    let level: Double  // Linear peak value (0.0 to 1.0+)
    let peakHoldLevel: Double?
    let width: CGFloat

    init(level: Double, peakHoldLevel: Double? = nil, width: CGFloat = 16) {
        self.level = level
        self.peakHoldLevel = peakHoldLevel
        self.width = width
    }

    var body: some View {
        GeometryReader { geometry in
            let height = geometry.size.height
            let db = linearPeakToDb(level)
            let fillRatio = dbToPosition(db)
            let yellowThreshold = dbToPosition(-6.0)
            let redThreshold = dbToPosition(-1.0)
            let greenHeight = min(fillRatio, yellowThreshold)
            let yellowHeight = fillRatio > yellowThreshold
                ? min(fillRatio - yellowThreshold, redThreshold - yellowThreshold)
                : 0.0
            let redHeight = fillRatio > redThreshold ? fillRatio - redThreshold : 0.0

            ZStack(alignment: .bottom) {
                RoundedRectangle(cornerRadius: 2)
                    .fill(Color.black.opacity(0.38))

                VStack(spacing: 0) {
                    Spacer(minLength: 0)
                    if redHeight > 0.001 {
                        Rectangle()
                            .fill(Color(red: 0.95, green: 0.18, blue: 0.18))
                            .frame(height: CGFloat(redHeight) * height)
                    }
                    if yellowHeight > 0.001 {
                        Rectangle()
                            .fill(Color(red: 0.95, green: 0.72, blue: 0.18))
                            .frame(height: CGFloat(yellowHeight) * height)
                    }
                    if greenHeight > 0.001 {
                        Rectangle()
                            .fill(Color(red: 0.22, green: 0.78, blue: 0.34))
                            .frame(height: CGFloat(greenHeight) * height)
                    }
                }
                .clipShape(RoundedRectangle(cornerRadius: 2))

                if let peakHoldLevel,
                   peakHoldLevel > 0.00001,
                   peakHoldLevel.isFinite {
                    let peakRatio = dbToPosition(linearPeakToDb(peakHoldLevel))
                    let markerY = min(max(height - (CGFloat(peakRatio) * height), 1), height - 1)
                    Rectangle()
                        .fill(Color.white.opacity(0.95))
                        .frame(width: width, height: 2)
                        .position(x: width / 2, y: markerY)
                        .shadow(color: .black.opacity(0.65), radius: 1)
                        .zIndex(2)
                }
            }
        }
        .frame(width: width)
    }
}

struct LevelMeterScale: View {
    private let ticks: [Double] = [0, -6, -12, -18, -24, -30, -40, -50, -60]
    let width: CGFloat

    var body: some View {
        GeometryReader { geometry in
            ZStack(alignment: .topLeading) {
                ForEach(ticks, id: \.self) { db in
                    let y = tickY(for: db, height: geometry.size.height)
                    HStack(spacing: 2) {
                        Text(tickLabel(db))
                            .font(.system(size: 8))
                            .foregroundColor(.secondary)
                            .frame(width: max(width - 6, 12), alignment: .trailing)
                        Rectangle()
                            .fill(Color.secondary.opacity(0.45))
                            .frame(width: 4, height: 1)
                    }
                    .position(x: width / 2, y: y)
                }
            }
        }
        .frame(width: width)
    }

    private func tickY(for db: Double, height: CGFloat) -> CGFloat {
        let rawY = height - (CGFloat(dbToPosition(db)) * height)
        return min(max(rawY, 6), max(height - 6, 6))
    }

    private func tickLabel(_ db: Double) -> String {
        db == 0 ? "0" : String(Int(db))
    }
}

struct LufsMiniMeterRow: View {
    let label: String
    let value: Double

    var body: some View {
        HStack(spacing: 3) {
            Text(label)
                .font(.system(size: 9, weight: .semibold))
                .foregroundColor(.secondary)
                .frame(width: 10, alignment: .leading)

            GeometryReader { geometry in
                ZStack(alignment: .leading) {
                    RoundedRectangle(cornerRadius: 2)
                        .fill(Color.black.opacity(0.35))
                    RoundedRectangle(cornerRadius: 2)
                        .fill(Color.white.opacity(0.85))
                        .frame(width: CGFloat(lufsToPosition(value)) * geometry.size.width)
                }
            }
            .frame(height: 6)

            Text(formatLufs(value))
                .font(.system(size: 9, design: .monospaced))
                .foregroundColor(.primary)
                .frame(width: 34, alignment: .trailing)
        }
    }

    private func formatLufs(_ lufs: Double) -> String {
        if lufs.isNaN || lufs.isInfinite || lufs < -60 {
            return "-∞"
        }
        return String(format: "%.1f", lufs)
    }
}

/// Level meter group showing GPUI-style peak meters with separate LUFS rows.
struct LevelMeterView: View {
    let title: String
    let channelPeaks: [Double]
    let peakHolds: [Double]
    let channelLabels: [String]
    let momentaryLufs: Double
    let shortTermLufs: Double
    let truePeakDbtp: Double
    let clipLatched: Bool
    let onClearClip: () -> Void

    private let scaleWidth: CGFloat = 24
    private let barWidth: CGFloat = 16
    private let barSpacing: CGFloat = 1

    var body: some View {
        VStack(spacing: 6) {
            Text(title)
                .font(.system(size: 11, weight: .semibold))
                .foregroundColor(.secondary)

            HStack(alignment: .top, spacing: barSpacing) {
                VStack(spacing: 4) {
                    LevelMeterScale(width: scaleWidth)
                        .frame(maxHeight: .infinity)
                    Text("0")
                        .font(.system(size: 9, weight: .medium))
                        .opacity(0)
                }
                .frame(width: scaleWidth)

                ForEach(Array(channelPeaks.indices), id: \.self) { index in
                    let label = index < channelLabels.count ? channelLabels[index] : "\(index + 1)"
                    VStack(spacing: 4) {
                        LevelMeterBar(
                            level: channelPeaks[index],
                            peakHoldLevel: peakHoldValue(for: index),
                            width: barWidth
                        )
                        .frame(maxHeight: .infinity)

                        Text(label)
                            .font(.system(size: 9, weight: .medium))
                            .foregroundColor(.secondary)
                            .frame(width: barWidth)
                            .lineLimit(1)
                            .minimumScaleFactor(0.6)
                    }
                }
            }
            .frame(maxHeight: .infinity)
            .padding(.horizontal, 4)

            VStack(spacing: 2) {
                LufsMiniMeterRow(label: "M", value: momentaryLufs)
                LufsMiniMeterRow(label: "S", value: shortTermLufs)
            }
            .padding(.horizontal, 5)

            HStack(spacing: 4) {
                Text("TP")
                    .font(.system(size: 9, weight: .semibold))
                    .foregroundColor(.secondary)
                Text(formatTruePeak(truePeakDbtp))
                    .font(.system(size: 9, design: .monospaced))
                    .foregroundColor(clipLatched ? .red : .primary)
                if clipLatched {
                    Button("CLIP", action: onClearClip)
                        .font(.system(size: 8, weight: .bold))
                        .buttonStyle(.borderless)
                        .foregroundColor(.red)
                        .help("Clear latched clip indicator")
                }
            }
            .padding(.horizontal, 5)
            .padding(.bottom, 4)
            .padding(.bottom, 6)
        }
        .frame(maxHeight: .infinity)
        .padding(.top, 6)
        .background(Color(nsColor: .controlBackgroundColor).opacity(0.72))
        .cornerRadius(4)
    }

    private func peakHoldValue(for index: Int) -> Double? {
        index < peakHolds.count ? peakHolds[index] : nil
    }

    private func formatTruePeak(_ value: Double) -> String {
        guard value.isFinite, value > -60 else { return "-∞" }
        return String(format: "%.1f", value)
    }
}

// MARK: - Device Hotplug Monitor

private func configBarHotplugCallback(
    _ objectID: AudioObjectID,
    _ numAddresses: UInt32,
    _ addresses: UnsafePointer<AudioObjectPropertyAddress>,
    _ clientData: UnsafeMutableRawPointer?
) -> OSStatus {
    DispatchQueue.main.async {
        DeviceHotplugMonitor.shared.notifyDevicesChanged()
    }
    return noErr
}

/// Listens for CoreAudio device-list and default-output changes so
/// plug/unplug is noticed without polling. cpal (which the daemon uses for
/// enumeration) exposes no hotplug events, and the daemon deliberately stays
/// out of the CoreAudio listener business, so the toolbar owns this.
private extension Notification.Name {
    static let configBarAudioDevicesChanged = Notification.Name(
        "org.spinorama.sotf.configbar.audio-devices-changed"
    )
}

private final class DeviceHotplugMonitor {
    static let shared = DeviceHotplugMonitor()

    var onDevicesChanged: (() -> Void)?

    private var listening = false
    private let devicesAddress = AudioObjectPropertyAddress(
        mSelector: kAudioHardwarePropertyDevices,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain
    )
    private let defaultAddress = AudioObjectPropertyAddress(
        mSelector: kAudioHardwarePropertyDefaultOutputDevice,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain
    )

    func notifyDevicesChanged() {
        onDevicesChanged?()
    }

    func start() {
        guard !listening else { return }
        var devicesAddress = self.devicesAddress
        var defaultAddress = self.defaultAddress
        let devicesStatus = AudioObjectAddPropertyListener(
            AudioObjectID(kAudioObjectSystemObject),
            &devicesAddress,
            configBarHotplugCallback,
            nil
        )
        let defaultStatus = AudioObjectAddPropertyListener(
            AudioObjectID(kAudioObjectSystemObject),
            &defaultAddress,
            configBarHotplugCallback,
            nil
        )
        if devicesStatus == noErr, defaultStatus == noErr {
            listening = true
        } else {
            print("DeviceHotplugMonitor: listener install failed (\(devicesStatus), \(defaultStatus))")
        }
    }

    func stop() {
        guard listening else { return }
        var devicesAddress = self.devicesAddress
        var defaultAddress = self.defaultAddress
        AudioObjectRemovePropertyListener(
            AudioObjectID(kAudioObjectSystemObject),
            &devicesAddress,
            configBarHotplugCallback,
            nil
        )
        AudioObjectRemovePropertyListener(
            AudioObjectID(kAudioObjectSystemObject),
            &defaultAddress,
            configBarHotplugCallback,
            nil
        )
        listening = false
    }
}

// MARK: - Configuration View (SwiftUI)

struct ConfigurationView: View {
    let client: AudioEngineClient
    let onClose: () -> Void
    let onRestartDaemon: () -> Void
    let restartActionTitle: () -> String
    let onViewDaemonLog: () -> Void
    let onViewConfigBarLog: () -> Void

    @State private var devices: [AudioEngineClient.AudioDevice] = []
    @State private var selectedDevice: String = ""
    @State private var volume: Float = 1.0
    // Audio Source Configuration
    // The daemon has no capture-source concept: capture always comes from
    // the HAL driver. A HAL/BlackHole picker here used to set local state
    // and update the footer while sending nothing the daemon understands,
    // so it was removed rather than left as a dead control.

    // HAL Configuration
    @State private var halInputChannels: Int = 2
    @State private var halOutputChannels: Int = 2
    @State private var programmaticInputChannelSync = false
    @State private var programmaticOutputChannelSync = false
    @State private var lastConfirmedInputChannels: Int = 2
    @State private var lastConfirmedOutputChannels: Int = 2
    @State private var channelMutationGeneration = 0
    @State private var channelMutationInFlight = false
    /// Output-channel count last raised automatically for the live chain;
    /// only such a count may be lowered automatically again.
    @State private var autoRaisedOutputChannels: Int? = nil
    /// True after the user picks an output-channel count manually; the
    /// chain-requirement sync then leaves the count alone until the next
    /// route switch.
    @State private var outputChannelsManuallyOwned = false

    // Error handling
    @State private var showingError = false
    @State private var errorMessage = ""

    // Level metering
    @State private var inputPeaks: [Double] = [0.0, 0.0]
    @State private var outputPeaks: [Double] = [0.0, 0.0]
    @State private var inputPeakHolds: [Double] = [0.0, 0.0]
    @State private var outputPeakHolds: [Double] = [0.0, 0.0]
    @State private var inputMomentaryLufs: Double = -60.0
    @State private var inputShortTermLufs: Double = -60.0
    @State private var outputMomentaryLufs: Double = -60.0
    @State private var outputShortTermLufs: Double = -60.0
    @State private var inputTruePeakDbtp: Double = -60.0
    @State private var outputTruePeakDbtp: Double = -60.0
    @State private var inputClipLatched = false
    @State private var outputClipLatched = false
    @State private var meteringTimer: Timer? = nil
    @State private var meteringRequestInFlight = false
    @State private var loadingDevices = false
    @State private var deviceRecoveryTimer: Timer? = nil
    @State private var daemonStatusTimer: Timer? = nil
    @State private var daemonStatusRequestInFlight = false
    @State private var reconnectDelay: TimeInterval = 1
    @State private var nextReconnectAttempt = Date.distantPast
    @State private var reconnectCountdown = 0
    @State private var volumeUpdateWorkItem: DispatchWorkItem?
    @State private var volumeMutationGeneration = 0
    @State private var lastConfirmedVolume: Float = 1.0
    @State private var programmaticVolumeSync = false
    @State private var lastDaemonSelectedDevice: String? = nil
    @State private var lastConfirmedDevice: String? = nil
    @State private var programmaticDeviceSelection: String? = nil
    @State private var deviceMutationGeneration = 0
    @State private var deviceMutationInFlight = false
    // Hotplug tracking: involuntary route loss fails over automatically and
    // remembers the preferred interface for replug restore. A manual route
    // change clears the failover state.
    @State private var hotplugDebounceWorkItem: DispatchWorkItem?
    @State private var knownDeviceNames: Set<String> = []
    @State private var preferredOutputDeviceName: String? = nil
    @State private var preferredOutputDeviceUID: String? = nil
    @State private var routeAutoFailedOver = false
    @State private var transientNotice: String? = nil
    @State private var transientNoticeWorkItem: DispatchWorkItem?
    @State private var liveRouteProfileID: String? = nil
    @State private var liveRouteDeviceUID: String? = nil
    // Option B: per-output DSP profiles.
    @State private var outputProfiles: [OutputProfileModel] = []
    @State private var profileAssignments: [String: String] = [:]
    // Stable UID -> last-seen display name, so remembered-but-unplugged
    // outputs keep a human label across restarts.
    @State private var knownDeviceLabels: [String: String] = [:]
    @State private var encryptionToggleGuard = EncryptionToggleGuard()
    @State private var daemonReachable = false
    @State private var systemOutputIsSotF = true
    @State private var currentSystemOutputName = ""
    @State private var daemonMuted = false
    @State private var daemonPipelineRecovery: String? = nil

    // Encryption state
    @State private var encryptionEnabled: Bool = true
    @State private var encryptionFingerprint: String = ""
    @State private var encryptionError: String? = nil
    @State private var pluginRackRefreshToken = 0
    @State private var loadingPluginConfiguration = false
    @State private var savingPluginConfiguration = false

    // HAL Configuration state
    @State private var halConfig: AudioEngineClient.HalConfigData = AudioEngineClient.HalConfigData()
    @State private var selectedSampleRate: UInt32 = 48000
    @State private var selectedBufferFrames: UInt32 = 512
    @State private var halConfigError: String? = nil
    @State private var programmaticSampleRateSync = false
    @State private var programmaticBufferFramesSync = false
    @State private var statusWatermark = ConfigBarStatusWatermark()
    @State private var daemonPipelineGeneration: UInt64? = nil

    let channelOptions = Array(1...32)
    /// Rates offered before the daemon reports its table (older daemons).
    static let fallbackSampleRateOptions: [UInt32] = [44100, 48000, 96000]

    /// Rates from the daemon's supported table once known, so 88200,
    /// 176400 and 192000 are not unreachable from the picker.
    var sampleRateOptions: [UInt32] {
        halConfig.supportedSampleRates.isEmpty
            ? Self.fallbackSampleRateOptions
            : halConfig.supportedSampleRates
    }
    var bufferFramesOptions: [UInt32] {
        ConfigBarBufferFrames.options(including: selectedBufferFrames)
    }

    private var selectedOutputDevice: AudioEngineClient.AudioDevice? {
        physicalOutputDevices.first { $0.name == selectedDevice }
    }

    private var selectedOutputDeviceChannelLimit: Int? {
        guard let channels = selectedOutputDevice?.channels, channels > 0 else {
            return nil
        }
        return min(max(channels, 1), 32)
    }

    private var outputChannelOptions: [Int] {
        Array(1...(selectedOutputDeviceChannelLimit ?? 32))
    }

    private func beginDaemonMutation() -> UInt64 {
        statusWatermark.beginMutation()
    }

    private func acceptsStatusSnapshot(_ generation: UInt64) -> Bool {
        statusWatermark.accepts(snapshotGeneration: generation)
    }

    private func adoptPipelineGeneration(from response: AudioEngineClient.Response?) {
        guard let generation = response?.data?["generation"]?.value as? Int,
              generation >= 0 else { return }
        daemonPipelineGeneration = UInt64(generation)
    }

    var body: some View {
        HStack(spacing: 0) {
            // Left level meter (input monitor)
            LevelMeterView(
                title: "Monitor In",
                channelPeaks: inputPeaks,
                peakHolds: inputPeakHolds,
                channelLabels: channelLabels(for: inputPeaks.count),
                momentaryLufs: inputMomentaryLufs,
                shortTermLufs: inputShortTermLufs,
                truePeakDbtp: inputTruePeakDbtp,
                clipLatched: inputClipLatched,
                onClearClip: { inputClipLatched = false }
            )
            .frame(width: meterWidth(for: inputPeaks.count))
            .padding(.leading, 8)

            // Main content with scroll
            VStack(spacing: 0) {
                if !daemonReachable {
                    HStack(spacing: 8) {
                        Image(systemName: "wifi.exclamationmark")
                            .foregroundColor(.orange)
                        let retryText = reconnectCountdown > 0
                            ? "retrying in \(reconnectCountdown)s"
                            : "reconnecting…"
                        Text("Daemon not running — controls are disabled; \(retryText)")
                            .font(.callout.weight(.medium))
                        Spacer()
                        Button(restartActionTitle()) {
                            onRestartDaemon()
                            updateDaemonStatus()
                        }
                        .buttonStyle(.borderless)
                    Button("Daemon Log") {
                        onViewDaemonLog()
                    }
                    .buttonStyle(.borderless)
                    Button("ConfigBar Log") {
                        onViewConfigBarLog()
                    }
                    .buttonStyle(.borderless)
                        ProgressView()
                            .controlSize(.small)
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                    .background(Color.orange.opacity(0.12))
                } else if let recovery = daemonPipelineRecovery {
                    HStack(spacing: 8) {
                        Image(systemName: "exclamationmark.triangle.fill")
                            .foregroundColor(.red)
                        Text("Audio pipeline fault: \(recovery)")
                            .font(.callout.weight(.medium))
                            .lineLimit(2)
                        Spacer()
                        Button(restartActionTitle()) {
                            onRestartDaemon()
                            updateDaemonStatus()
                        }
                        .buttonStyle(.bordered)
                        Button("Daemon Log") {
                            onViewDaemonLog()
                        }
                        .buttonStyle(.borderless)
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                    .background(Color.red.opacity(0.14))
                } else if !systemOutputIsSotF {
                    HStack(spacing: 8) {
                        Image(systemName: "speaker.wave.2.trianglebadge.exclamationmark")
                            .foregroundColor(.orange)
                        Text(
                            currentSystemOutputName.isEmpty
                                ? "System audio is bypassing SotF — macOS Sound Output is not set to SotF Virtual Audio"
                                : "System audio is bypassing SotF — macOS Sound Output is \"\(currentSystemOutputName)\""
                        )
                        .font(.callout.weight(.medium))
                        Spacer()
                        Button("Route System Audio Through SotF") {
                            if StatusBarController.setSystemDefaultOutputToSotF() {
                                systemOutputIsSotF = true
                                currentSystemOutputName = "SotF Virtual Audio"
                            }
                        }
                        .buttonStyle(.borderedProminent)
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                    .background(Color.orange.opacity(0.16))
                } else if daemonMuted {
                    HStack(spacing: 8) {
                        Image(systemName: "speaker.slash.fill")
                            .foregroundColor(.orange)
                        Text("Output is muted (macOS mute key is active on SotF Virtual Audio)")
                            .font(.callout.weight(.medium))
                        Spacer()
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                    .background(Color.orange.opacity(0.14))
                }

                if let notice = transientNotice {
                    HStack(spacing: 8) {
                        Image(systemName: "info.circle")
                            .foregroundColor(.blue)
                        Text(notice)
                            .font(.callout)
                        Spacer()
                        Button("Dismiss") {
                            transientNoticeWorkItem?.cancel()
                            transientNotice = nil
                        }
                        .buttonStyle(.borderless)
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                    .background(Color.blue.opacity(0.1))
                }

                // Scrollable configuration content
                ScrollView(.vertical, showsIndicators: true) {
                    VStack(spacing: 12) {

            GroupBox(label: Label("HAL Input (from macOS apps)", systemImage: "waveform.path")) {
                HStack(spacing: 8) {
                    Text("Input Channels:")
                        .font(.callout.weight(.medium))
                        .frame(width: 112, alignment: .leading)

                    Picker("", selection: $halInputChannels) {
                        ForEach(channelOptions, id: \.self) { count in
                            Text("\(count) channel\(count == 1 ? "" : "s")").tag(count)
                        }
                    }
                    .pickerStyle(.menu)
                    .labelsHidden()
                    .frame(width: 150)
                    .onChange(of: halInputChannels) { _, newValue in
                        syncMeterArrays(inputChannels: newValue)
                        if programmaticInputChannelSync {
                            programmaticInputChannelSync = false
                            return
                        }
                        applyHALConfiguration()
                    }

                    Spacer()

                    HStack(spacing: 4) {
                        Image(systemName: "info.circle")
                            .foregroundColor(.blue)
                        Text("Captures macOS audio (usually 2 for stereo)")
                            .font(.caption)
                            .foregroundColor(.secondary)
                    }
                }
                .padding(10)
            }

            // Audio Output Section
            GroupBox(label: Label("Audio Output (to speakers)", systemImage: "hifispeaker")) {
                VStack(alignment: .leading, spacing: 8) {
                    HStack(spacing: 8) {
                        Text("Output Device:")
                            .font(.callout.weight(.medium))
                            .frame(width: 112, alignment: .leading)

                        Picker("Device", selection: $selectedDevice) {
                            if physicalOutputDevices.isEmpty {
                                Text(outputDevicePlaceholderText).tag("")
                            }

                            ForEach(physicalOutputDevices, id: \.name) { device in
                                HStack {
                                    Text(device.name)
                                    if device.is_default {
                                        Text("(default)")
                                            .foregroundColor(.secondary)
                                            .font(.caption)
                                    }
                                    if let channels = device.channels, let sampleRate = device.sample_rate {
                                        Text("- \(channels)ch @ \(sampleRate/1000)kHz")
                                            .foregroundColor(.secondary)
                                            .font(.caption)
                                    }
                                }
                                .tag(device.name)
                            }
                        }
                        .pickerStyle(.menu)
                        .labelsHidden()
                        .accessibilityIdentifier("audio.outputDevicePicker")
                        .onChange(of: selectedDevice) { _, newDevice in
                            guard !newDevice.isEmpty else { return }
                            if programmaticDeviceSelection == newDevice {
                                programmaticDeviceSelection = nil
                                syncOutputChannelsToSelectedDevice(applyChange: false)
                                return
                            }
                            guard !isVirtualDevice(newDevice) else {
                                errorMessage = "Virtual audio devices cannot be used as Systemwide speaker output. Select hardware speakers/headphones here, and select SotF Virtual Audio in macOS Sound Output."
                                showingError = true
                                loadDevices()
                                return
                            }
                            // A manual route change takes control back from
                            // any automatic failover state.
                            autoRaisedOutputChannels = nil
                            outputChannelsManuallyOwned = false
                            routeAutoFailedOver = false
                            preferredOutputDeviceName = nil
                            preferredOutputDeviceUID = nil
                            let previousDevice = lastConfirmedDevice ?? lastDaemonSelectedDevice
                            let previousOutputChannels = lastConfirmedOutputChannels
                            let requestedOutputChannels = min(
                                max(halOutputChannels, 1),
                                selectedOutputDeviceChannelLimit ?? 32
                            )
                            if halOutputChannels != requestedOutputChannels {
                                programmaticOutputChannelSync = true
                                halOutputChannels = requestedOutputChannels
                                syncMeterArrays(outputChannels: requestedOutputChannels)
                            }
                            _ = beginDaemonMutation()
                            deviceMutationGeneration &+= 1
                            let mutationGeneration = deviceMutationGeneration
                            deviceMutationInFlight = true
                            let fields: [String: Any] = [
                                "output_device": newDevice,
                                "output_channels": requestedOutputChannels,
                            ]
                            sendApplyConfiguration(fields) { response in
                                guard mutationGeneration == deviceMutationGeneration else { return }
                                deviceMutationInFlight = false
                                adoptPipelineGeneration(from: response)
                                if response?.success == true {
                                    lastConfirmedDevice = newDevice
                                    lastDaemonSelectedDevice = newDevice
                                    lastConfirmedOutputChannels = requestedOutputChannels
                                    pluginRackRefreshToken += 1
                                    refreshHalConfig()
                                    refreshOutputProfiles()
                                    updateDaemonStatus()
                                } else {
                                    errorMessage = response?.error ?? "Failed to set output device: \(newDevice)"
                                    showingError = true
                                    if let previous = previousDevice {
                                        programmaticDeviceSelection = previous
                                        selectedDevice = previous
                                    }
                                    if halOutputChannels != previousOutputChannels {
                                        programmaticOutputChannelSync = true
                                        halOutputChannels = previousOutputChannels
                                        syncMeterArrays(outputChannels: previousOutputChannels)
                                    }
                                    loadDevices()
                                }
                            }
                        }

                        Button(action: {
                            loadDevices()
                        }) {
                            Image(systemName: loadingDevices ? "hourglass" : "arrow.clockwise")
                        }
                        .buttonStyle(.borderless)
                        .disabled(loadingDevices)
                        .help("Refresh output devices")
                    }
                    .onAppear {
                        loadDevices()
                    }

                    Divider()

                    HStack(spacing: 8) {
                        Text("Output Channels:")
                            .font(.callout.weight(.medium))
                            .frame(width: 112, alignment: .leading)

                        Picker("", selection: $halOutputChannels) {
                            ForEach(outputChannelOptions, id: \.self) { count in
                                Text("\(count) channel\(count == 1 ? "" : "s")").tag(count)
                            }
                        }
                        .pickerStyle(.menu)
                        .labelsHidden()
                        .frame(width: 150)
                        .accessibilityIdentifier("audio.outputChannelsPicker")
                        .onChange(of: halOutputChannels) { _, newValue in
                            syncMeterArrays(outputChannels: min(max(newValue, 1), 32))
                            if programmaticOutputChannelSync {
                                programmaticOutputChannelSync = false
                                return
                            }
                            // A manual choice owns the count again; the
                            // chain-requirement sync must not touch it.
                            autoRaisedOutputChannels = nil
                            outputChannelsManuallyOwned = true
                            applyHALConfiguration()
                        }

                        Spacer()

                        HStack(spacing: 4) {
                            Image(systemName: "info.circle")
                                .foregroundColor(.blue)
                            Text(outputChannelsHelpText)
                                .font(.caption)
                                .foregroundColor(.secondary)
                        }
                    }

                    Divider()

                    HStack(spacing: 8) {
                        Text("Volume:")
                            .font(.callout.weight(.medium))
                            .frame(width: 112, alignment: .leading)
                        HighContrastSlider(
                            value: Binding(
                                get: { Double(volume) },
                                set: { volume = Float($0) }
                            ),
                            range: 0...1,
                            step: 0.01
                        )
                            .onChange(of: volume) { _, newVolume in
                                if programmaticVolumeSync {
                                    programmaticVolumeSync = false
                                    lastConfirmedVolume = newVolume
                                    return
                                }
                                _ = beginDaemonMutation()
                                volumeMutationGeneration &+= 1
                                let generation = volumeMutationGeneration
                                let previousVolume = lastConfirmedVolume
                                volumeUpdateWorkItem?.cancel()
                                let work = DispatchWorkItem {
                                    client.sendCommandAsync(["command": "set_volume", "volume": newVolume]) { response in
                                        guard generation == volumeMutationGeneration else { return }
                                        volumeUpdateWorkItem = nil
                                        if response?.success != true {
                                            errorMessage = response?.error ?? "Failed to set volume"
                                            showingError = true
                                            programmaticVolumeSync = true
                                            volume = previousVolume
                                        } else {
                                            lastConfirmedVolume = newVolume
                                        }
                                    }
                                }
                                volumeUpdateWorkItem = work
                                DispatchQueue.main.asyncAfter(deadline: .now() + 0.05, execute: work)
                            }
                        Text("\(Int(volume * 100))%")
                            .monospacedDigit()
                            .frame(width: 44, alignment: .trailing)
                    }
                }
                .padding(10)
            }

            // Plugin Configuration Section
            GroupBox(label: Label("Outputs & DSP Profiles", systemImage: "hifispeaker.2")) {
                VStack(alignment: .leading, spacing: 8) {
                    HStack {
                        Button {
                            loadPluginConfig()
                        } label: {
                            if loadingPluginConfiguration {
                                HStack(spacing: 6) {
                                    ProgressView()
                                        .controlSize(.small)
                                    Text("Loading…")
                                }
                            } else {
                                Text("Load Configuration...")
                            }
                        }
                        .disabled(loadingPluginConfiguration || savingPluginConfiguration)

                        Button {
                            savePluginConfig()
                        } label: {
                            if savingPluginConfiguration {
                                HStack(spacing: 6) {
                                    ProgressView()
                                        .controlSize(.small)
                                    Text("Saving…")
                                }
                            } else {
                                Text("Save Configuration...")
                            }
                        }
                        .disabled(loadingPluginConfiguration || savingPluginConfiguration)

                        Spacer()
                    }

                    Divider()

                    OutputProfilesView(
                        client: client,
                        entries: outputRouteEntries,
                        profiles: outputProfiles,
                        outputChannels: halOutputChannels,
                        availableOutputChannels: selectedOutputDeviceChannelLimit,
                        onLiveOutputChannelsRequirement: { syncOutputChannelsToChainRequirement($0) },
                        refreshTrigger: pluginRackRefreshToken,
                        onSwitchRoute: { switchOutputRoute(to: $0, profileID: $1) },
                        onAssignProfile: { assignProfile(to: $0, profileID: $1) },
                        onSaveProfile: { saveOutputProfile($0, completion: $1) },
                        onCreateProfile: { createOutputProfile(named: $0) },
                        onRenameProfile: { renameOutputProfile(id: $0, name: $1) },
                        onDeleteProfile: { deleteOutputProfile(id: $0) }
                    )
                }
                .padding(10)
            }

            // Security Section
            GroupBox(label: Label("Security", systemImage: "lock.shield")) {
                VStack(alignment: .leading, spacing: 8) {
                    HStack {
                        Toggle("Encrypt audio data", isOn: $encryptionEnabled)
                            .onChange(of: encryptionEnabled) { _, newValue in
                                if encryptionToggleGuard.consumeProgrammaticChange() {
                                    return
                                }
                                setEncryption(enabled: newValue)
                            }

                        Spacer()

                        // Status indicator
                        HStack(spacing: 4) {
                            Image(systemName: encryptionEnabled ? "lock.fill" : "lock.open")
                                .foregroundColor(encryptionEnabled ? .green : .secondary)
                            if !encryptionFingerprint.isEmpty {
                                Text(encryptionFingerprint.prefix(8) + "...")
                                    .font(.system(size: 10, design: .monospaced))
                                    .foregroundColor(.secondary)
                            }
                        }
                    }

                    Text("When enabled, audio data is encrypted in memory to prevent other users or processes from accessing it. Recommended for multi-user systems.")
                        .font(.caption)
                        .foregroundColor(.secondary)
                        .padding(.leading, 20)

                    // Error state (conditional)
                    if let error = encryptionError {
                        HStack(spacing: 4) {
                            Image(systemName: "exclamationmark.triangle.fill")
                                .foregroundColor(.orange)
                            Text(error)
                                .font(.caption)
                                .foregroundColor(.orange)
                        }
                    }

                    Divider()

                    HStack {
                        Button("Rotate Key") {
                            rotateEncryptionKey()
                        }
                        .help("Generate a new encryption key")

                        Spacer()

                        Button("Refresh Status") {
                            refreshEncryptionStatus()
                        }
                    }
                }
                .padding(10)
            }
            .onAppear {
                refreshEncryptionStatus()
            }


            // HAL Driver Configuration Section
            GroupBox(label: Label("HAL Driver Configuration", systemImage: "cpu")) {
                VStack(alignment: .leading, spacing: 8) {
                    // Status row
                    HStack {
                        // Driver status
                        HStack(spacing: 4) {
                            Image(systemName: halConfig.driverReady ? "checkmark.circle.fill" : "xmark.circle.fill")
                                .foregroundColor(halConfig.driverReady ? .green : .red)
                            Text(halConfig.driverReady ? "Driver Ready" : "Driver Not Ready")
                                .font(.caption)
                        }

                        Spacer()

                        // Active status
                        HStack(spacing: 4) {
                            Image(systemName: halConfig.active ? "waveform" : "waveform.slash")
                                .foregroundColor(halConfig.active ? .green : .secondary)
                            Text(halConfig.active ? "HAL Stream Active" : "HAL Stream Idle")
                                .font(.caption)
                                .foregroundColor(halConfig.active ? .primary : .secondary)
                        }

                        Spacer()

                        Button(action: refreshHalConfig) {
                            Image(systemName: "arrow.clockwise")
                        }
                        .help("Refresh HAL status")
                    }

                    Divider()

                    // Sample Rate
                    HStack {
                        Text("Sample Rate:")
                            .frame(width: 100, alignment: .leading)
                            .accessibilityIdentifier("hal.sampleRateLabel")

                        Picker("", selection: $selectedSampleRate) {
                            ForEach(sampleRateOptions, id: \.self) { rate in
                                Text("\(rate) Hz").tag(rate)
                            }
                        }
                        .pickerStyle(.segmented)
                        // A fixed 250 pt squeezed six daemon-reported rates
                        // until the control overflowed over its label.
                        .frame(width: CGFloat(max(3, sampleRateOptions.count)) * 88)
                        .accessibilityIdentifier("hal.sampleRatePicker")
                        .onChange(of: selectedSampleRate) { _, newRate in
                            if programmaticSampleRateSync {
                                programmaticSampleRateSync = false
                                return
                            }
                            setSampleRate(newRate)
                        }

                        Spacer()

                        // Show actual rate if different from requested
                        if halConfig.actualSampleRate != selectedSampleRate && halConfig.actualSampleRate != 0 {
                            HStack(spacing: 4) {
                                Image(systemName: "arrow.right")
                                    .foregroundColor(.orange)
                                Text("Actual: \(halConfig.actualSampleRate) Hz")
                                    .font(.caption)
                                    .foregroundColor(.orange)
                            }
                        }
                    }

                    // Buffer Frames
                    HStack {
                        Text("Buffer Size:")
                            .frame(width: 100, alignment: .leading)

                        Picker("", selection: $selectedBufferFrames) {
                            ForEach(bufferFramesOptions, id: \.self) { frames in
                                Text("\(frames) frames").tag(frames)
                            }
                        }
                        .pickerStyle(.menu)
                        .frame(width: 150)
                        .onChange(of: selectedBufferFrames) { _, newFrames in
                            if programmaticBufferFramesSync {
                                programmaticBufferFramesSync = false
                                return
                            }
                            setBufferFrames(newFrames)
                        }

                        // Calculate latency
                        let latencyMs = Double(selectedBufferFrames) / Double(selectedSampleRate) * 1000.0
                        Text(String(format: "≈ %.1f ms latency", latencyMs))
                            .font(.caption)
                            .foregroundColor(.secondary)

                        Spacer()

                        // Show actual buffer if different
                        if halConfig.actualBufferFrames != selectedBufferFrames && halConfig.actualBufferFrames != 0 {
                            HStack(spacing: 4) {
                                Image(systemName: "arrow.right")
                                    .foregroundColor(.orange)
                                Text("Actual: \(halConfig.actualBufferFrames)")
                                    .font(.caption)
                                    .foregroundColor(.orange)
                            }
                        }
                    }

                    // Config negotiation status
                    if halConfig.configStatus != 0 {
                        HStack(spacing: 4) {
                            let (statusIcon, statusText, statusColor) = configStatusDisplay(halConfig.configStatus)
                            Image(systemName: statusIcon)
                                .foregroundColor(statusColor)
                            Text(statusText)
                                .font(.caption)
                                .foregroundColor(statusColor)

                            if halConfig.configSource == 1 {
                                Text("(HAL initiated)")
                                    .font(.caption)
                                    .foregroundColor(.secondary)
                            } else if halConfig.configSource == 2 {
                                Text("(Daemon initiated)")
                                    .font(.caption)
                                    .foregroundColor(.secondary)
                            }
                        }
                    }

                    // Error display
                    if let error = halConfigError {
                        HStack(spacing: 4) {
                            Image(systemName: "exclamationmark.triangle.fill")
                                .foregroundColor(.orange)
                            Text(error)
                                .font(.caption)
                                .foregroundColor(.orange)
                        }
                    }

                    // Info text
                    Text("Sample rate and buffer size affect audio quality and latency. Lower buffer sizes reduce latency but may cause audio glitches on slower systems.")
                        .font(.caption)
                        .foregroundColor(.secondary)
                        .padding(.top, 2)
                }
                .padding(10)
            }
            .onAppear {
                refreshHalConfig()
            }
                    }  // End of scrollable VStack
                    .padding(.horizontal, 12)
                    .padding(.vertical, 10)
                    .disabled(!daemonReachable)
                }  // End of ScrollView

                // Status bar (fixed at bottom, not scrollable)
                Divider()
                HStack {
                    let footerColor: Color = {
                        if !daemonReachable { return .secondary }
                        if daemonPipelineRecovery != nil { return .red }
                        if !systemOutputIsSotF || daemonMuted { return .orange }
                        return .green
                    }()
                    let footerText: String = {
                        if !daemonReachable {
                            return "Daemon not running — retrying…"
                        }
                        if daemonPipelineRecovery != nil {
                            return "Pipeline fault — audio processing halted"
                        }
                        if !systemOutputIsSotF {
                            return "Bypassed: macOS output is not SotF Virtual Audio"
                        }
                        if daemonMuted {
                            return "Muted | \(halInputChannels)ch in → \(halOutputChannels)ch out"
                        }
                        let flowLabel = halConfig.active ? "Processing system audio" : "Ready (standby)"
                        return "\(flowLabel) | \(halInputChannels)ch in → \(halOutputChannels)ch out"
                    }()
                    Image(systemName: "circle.fill")
                        .foregroundColor(footerColor)
                    Text(footerText)
                        .foregroundColor(.secondary)
                }
                .padding()
            }  // End of main VStack

            // Right level meter (after plugin chain)
            LevelMeterView(
                title: "Post Chain",
                channelPeaks: outputPeaks,
                peakHolds: outputPeakHolds,
                channelLabels: channelLabels(for: outputPeaks.count),
                momentaryLufs: outputMomentaryLufs,
                shortTermLufs: outputShortTermLufs,
                truePeakDbtp: outputTruePeakDbtp,
                clipLatched: outputClipLatched,
                onClearClip: { outputClipLatched = false }
            )
            .frame(width: meterWidth(for: outputPeaks.count))
            .padding(.trailing, 8)
        }  // End of HStack
        .frame(minWidth: 820, minHeight: 600)
        .onAppear {
            knownDeviceLabels = (UserDefaults.standard.dictionary(
                forKey: Self.deviceLabelDefaultsKey
            ) as? [String: String]) ?? [:]
            loadDevices()
            updateDaemonStatus()
            refreshOutputProfiles()
            startDaemonStatusTimer()
            startMeteringTimer()
            DeviceHotplugMonitor.shared.onDevicesChanged = {
                NotificationCenter.default.post(
                    name: .configBarAudioDevicesChanged,
                    object: nil
                )
            }
            DeviceHotplugMonitor.shared.start()
        }
        .onDisappear {
            stopDaemonStatusTimer()
            stopMeteringTimer()
            stopDeviceRecoveryPolling()
            volumeUpdateWorkItem?.cancel()
            hotplugDebounceWorkItem?.cancel()
            transientNoticeWorkItem?.cancel()
            DeviceHotplugMonitor.shared.onDevicesChanged = nil
            DeviceHotplugMonitor.shared.stop()
        }
        .onReceive(NotificationCenter.default.publisher(for: .configBarAudioDevicesChanged)) { _ in
            scheduleHotplugRefresh()
        }
        // Window uses isReleasedWhenClosed = false, so hiding via close/Cmd+W
        // does not trigger SwiftUI onDisappear. Stop/restart timers explicitly
        // on ConfigurationWindow visibility changes only — AppKit also posts
        // NSWindow.willCloseNotification when any Picker/Menu popup, sheet,
        // popover, or tooltip closes, and reacting to those killed the 10 Hz
        // metering and 1 Hz status timers while the config window stayed open.
        .onReceive(NotificationCenter.default.publisher(for: NSWindow.willCloseNotification)) { notification in
            guard notification.object is ConfigurationWindow else { return }
            stopDaemonStatusTimer()
            stopMeteringTimer()
            stopDeviceRecoveryPolling()
        }
        .onReceive(NotificationCenter.default.publisher(for: NSWindow.didBecomeKeyNotification)) { notification in
            guard notification.object is ConfigurationWindow else { return }
            if daemonStatusTimer == nil {
                updateDaemonStatus()
                startDaemonStatusTimer()
            }
            if meteringTimer == nil {
                startMeteringTimer()
            }
        }
        .alert("Configuration Error", isPresented: $showingError) {
            Button("OK", role: .cancel) { }
        } message: {
            Text(errorMessage)
        }
    }

    private func meterWidth(for channelCount: Int) -> CGFloat {
        let count = max(channelCount, 1)
        return max(84, 34 + CGFloat(count * 17))
    }

    private func channelLabels(for channelCount: Int) -> [String] {
        switch max(channelCount, 1) {
        case 1:
            return ["M"]
        case 2:
            return ["L", "R"]
        case 4:
            return ["L", "R", "Ls", "Rs"]
        case 5:
            return ["L", "R", "C", "Ls", "Rs"]
        case 6:
            return ["L", "R", "C", "LFE", "Ls", "Rs"]
        case 8:
            return ["L", "R", "C", "LFE", "Ls", "Rs", "Lrs", "Rrs"]
        default:
            return (1...max(channelCount, 1)).map { "\($0)" }
        }
    }

    private func startMeteringTimer() {
        guard meteringTimer == nil else { return }
        meteringTimer = Timer.scheduledTimer(withTimeInterval: 0.1, repeats: true) { _ in
            updateMetering()
        }
    }

    private func stopMeteringTimer() {
        meteringTimer?.invalidate()
        meteringTimer = nil
    }

    private func startDaemonStatusTimer() {
        guard daemonStatusTimer == nil else { return }
        daemonStatusTimer = Timer.scheduledTimer(withTimeInterval: 1.0, repeats: true) { _ in
            updateReconnectCountdown()
            updateDaemonStatus()
        }
    }

    private func stopDaemonStatusTimer() {
        daemonStatusTimer?.invalidate()
        daemonStatusTimer = nil
    }

    private func updateReconnectCountdown() {
        guard !daemonReachable else {
            reconnectCountdown = 0
            return
        }
        reconnectCountdown = max(
            0,
            Int(ceil(nextReconnectAttempt.timeIntervalSinceNow))
        )
    }

    private func updateDaemonStatus() {
        guard daemonReachable || Date() >= nextReconnectAttempt else { return }
        guard !daemonStatusRequestInFlight else { return }
        daemonStatusRequestInFlight = true
        let statusGeneration = statusWatermark.generation

        let systemOut = StatusBarController.querySystemDefaultOutput()
        systemOutputIsSotF = systemOut.isSotF
        currentSystemOutputName = systemOut.name

        AudioEngineClient.pollStatus { status, reachable in
            daemonStatusRequestInFlight = false
            daemonReachable = reachable
            if reachable {
                reconnectDelay = 1
                nextReconnectAttempt = .distantPast
                reconnectCountdown = 0
            } else {
                nextReconnectAttempt = Date().addingTimeInterval(reconnectDelay)
                reconnectCountdown = Int(ceil(reconnectDelay))
                reconnectDelay = min(reconnectDelay * 2, 16)
            }
            applyDaemonStatus(status, snapshotGeneration: statusGeneration)
        }
    }

    private func applyDaemonStatus(
        _ status: AudioEngineClient.Status,
        snapshotGeneration: UInt64
    ) {
        guard acceptsStatusSnapshot(snapshotGeneration) else { return }
        daemonPipelineGeneration = status.generation
        daemonMuted = status.muted
        daemonPipelineRecovery = status.pipelineRecovery
        if !channelMutationInFlight {
            if let inputChannels = status.inputChannels, inputChannels > 0 {
                let confirmed = min(max(inputChannels, 1), 32)
                lastConfirmedInputChannels = confirmed
                if confirmed != halInputChannels {
                    programmaticInputChannelSync = true
                    halInputChannels = confirmed
                    syncMeterArrays(inputChannels: confirmed)
                }
            }

            let daemonOutputChannels = status.outputChannels ?? status.channels
            if let channels = daemonOutputChannels, channels > 0 {
                let confirmed = min(max(channels, 1), 32)
                lastConfirmedOutputChannels = confirmed
                if confirmed != halOutputChannels {
                    programmaticOutputChannelSync = true
                    halOutputChannels = confirmed
                    syncMeterArrays(outputChannels: confirmed)
                }
            }
        }

        // The HAL stream indicator must track the live driver snapshot, not
        // just the one-shot get_hal_config read taken when this view appears.
        // The 1 Hz status poll carries the authoritative capture flag, so a
        // stale "Idle" can never linger (or read inverted) after IO starts.
        if let captureActive = status.captureActive {
            halConfig.active = captureActive
        }
        if let halDriverReady = status.halDriverReady {
            halConfig.driverReady = halDriverReady
        }
        if let routeProfileID = status.routeProfileID {
            liveRouteProfileID = routeProfileID
        }
        if let routeDeviceUID = status.routeDeviceUID {
            liveRouteDeviceUID = routeDeviceUID
        }

        if daemonReachable, volumeUpdateWorkItem == nil {
            let confirmedVolume = min(max(status.volume, 0), 1)
            lastConfirmedVolume = confirmedVolume
            if abs(volume - confirmedVolume) > 0.0001 {
                programmaticVolumeSync = true
                volume = confirmedVolume
            }
        }

        guard let daemonDevice = status.selectedDevice,
              !daemonDevice.isEmpty,
              !isVirtualDevice(daemonDevice),
              physicalOutputDevices.contains(where: { $0.name == daemonDevice }) else {
            return
        }

        guard !deviceMutationInFlight else { return }

        lastDaemonSelectedDevice = daemonDevice
        lastConfirmedDevice = daemonDevice
        guard selectedDevice != daemonDevice else { return }

        programmaticDeviceSelection = daemonDevice
        selectedDevice = daemonDevice
        syncOutputChannelsToSelectedDevice(applyChange: false)
    }

    private func updateMetering() {
        guard daemonReachable else {
            inputPeaks = decayedPeaks(inputPeaks)
            outputPeaks = decayedPeaks(outputPeaks)
            return
        }

        guard !meteringRequestInFlight else {
            let nextInputPeaks = decayedPeaks(inputPeaks)
            let nextOutputPeaks = decayedPeaks(outputPeaks)
            inputPeakHolds = updatedPeakHolds(previous: inputPeakHolds, current: nextInputPeaks)
            outputPeakHolds = updatedPeakHolds(previous: outputPeakHolds, current: nextOutputPeaks)
            inputPeaks = nextInputPeaks
            outputPeaks = nextOutputPeaks
            return
        }

        meteringRequestInFlight = true
        AudioEngineClient.pollMetering { metering in
            meteringRequestInFlight = false
            applyMetering(metering)
        }
    }

    private func applyMetering(_ metering: AudioEngineClient.MeteringData?) {
        var nextInputPeaks = inputPeaks
        var nextOutputPeaks = outputPeaks

        if let metering = metering {
            switch ConfigBarMeteringGeneration.evaluate(
                meterGeneration: metering.generation,
                knownGeneration: daemonPipelineGeneration
            ) {
            case .ignoreStale:
                inputPeaks = decayedPeaks(inputPeaks)
                outputPeaks = decayedPeaks(outputPeaks)
                return
            case .adoptNewer(let newerGeneration):
                daemonPipelineGeneration = newerGeneration
                updateDaemonStatus()
            case .accept:
                break
            }
            // Input peaks from pre-processing monitor
            if let input = metering.input {
                if !input.channelPeaks.isEmpty {
                    nextInputPeaks = sanitizedPeaks(input.channelPeaks)
                } else {
                    nextInputPeaks = sanitizedPeaks(Array(repeating: input.peak, count: max(inputPeaks.count, 1)))
                }
            } else {
                nextInputPeaks = decayedPeaks(inputPeaks)
            }

            if let input = metering.input {
                inputMomentaryLufs = input.momentary
                inputShortTermLufs = input.shortTerm
                if let truePeak = input.truePeaksDbtp.filter(\.isFinite).max() {
                    inputTruePeakDbtp = truePeak
                    if truePeak >= 0 {
                        inputClipLatched = true
                    }
                } else {
                    inputTruePeakDbtp = -60.0
                }
            }

            // Output peaks from post-processing monitor
            if let output = metering.output {
                if !output.channelPeaks.isEmpty {
                    nextOutputPeaks = sanitizedPeaks(output.channelPeaks)
                } else {
                    nextOutputPeaks = sanitizedPeaks(Array(repeating: output.peak, count: max(outputPeaks.count, 1)))
                }
                outputMomentaryLufs = output.momentary
                outputShortTermLufs = output.shortTerm
                if let truePeak = output.truePeaksDbtp.filter(\.isFinite).max() {
                    outputTruePeakDbtp = truePeak
                    if truePeak >= 0 {
                        outputClipLatched = true
                    }
                } else {
                    outputTruePeakDbtp = -60.0
                }
            } else {
                nextOutputPeaks = decayedPeaks(outputPeaks)
            }
        } else {
            nextInputPeaks = decayedPeaks(inputPeaks)
            nextOutputPeaks = decayedPeaks(outputPeaks)
        }

        inputPeakHolds = updatedPeakHolds(previous: inputPeakHolds, current: nextInputPeaks)
        outputPeakHolds = updatedPeakHolds(previous: outputPeakHolds, current: nextOutputPeaks)
        inputPeaks = nextInputPeaks
        outputPeaks = nextOutputPeaks
    }

    private func syncMeterArrays(inputChannels: Int? = nil, outputChannels: Int? = nil) {
        if let inputChannels {
            inputPeaks = resizedPeaks(inputPeaks, count: inputChannels)
            inputPeakHolds = resizedPeaks(inputPeakHolds, count: inputChannels)
        }
        if let outputChannels {
            outputPeaks = resizedPeaks(outputPeaks, count: outputChannels)
            outputPeakHolds = resizedPeaks(outputPeakHolds, count: outputChannels)
        }
    }

    private func resizedPeaks(_ peaks: [Double], count: Int) -> [Double] {
        let target = min(max(count, 1), 32)
        if peaks.count == target {
            return peaks
        }
        if peaks.count > target {
            return Array(peaks.prefix(target))
        }
        return peaks + Array(repeating: 0.0, count: target - peaks.count)
    }

    private func sanitizedPeaks(_ peaks: [Double]) -> [Double] {
        sanitizeConfigBarPeaks(peaks)
    }

    private func decayedPeaks(_ peaks: [Double]) -> [Double] {
        decayConfigBarPeaks(peaks)
    }

    private func updatedPeakHolds(previous: [Double], current: [Double]) -> [Double] {
        updateConfigBarPeakHolds(previous: previous, current: current)
    }

    /// Virtual device patterns that should not be used as speaker output.
    /// Check if a device name matches a virtual device pattern
    private func isVirtualDevice(_ name: String) -> Bool {
        isConfigBarVirtualDevice(name)
    }

    private var physicalOutputDevices: [AudioEngineClient.AudioDevice] {
        devices.filter { !isVirtualDevice($0.name) }
    }

    private var outputChannelsHelpText: String {
        if let limit = selectedOutputDeviceChannelLimit {
            return "Selected interface supports \(limit) channel\(limit == 1 ? "" : "s")"
        }
        return "2=stereo, 6=5.1, 10=5.1.4, up to 32"
    }

    private var outputDevicePlaceholderText: String {
        if loadingDevices {
            return "Refreshing hardware output devices..."
        }
        if deviceRecoveryTimer != nil {
            return "Waiting for CoreAudio hardware devices..."
        }
        return "No hardware output devices"
    }

    /// Hotplug notifications arrive in bursts (one per added/removed
    /// device, plus a default-route change). Coalesce them into one reload.
    private func scheduleHotplugRefresh() {
        hotplugDebounceWorkItem?.cancel()
        let work = DispatchWorkItem { loadDevices() }
        hotplugDebounceWorkItem = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5, execute: work)
    }

    private func showTransientNotice(_ message: String) {
        transientNoticeWorkItem?.cancel()
        transientNotice = message
        let work = DispatchWorkItem { transientNotice = nil }
        transientNoticeWorkItem = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 8, execute: work)
    }

    private func uidOfDevice(named name: String) -> String? {
        physicalOutputDevices.first { $0.name == name }?.uid
    }

    /// Reconcile plug/unplug against the previous enumeration. A vanished
    /// live route fails over to the reconciled selection and pushes it to
    /// the daemon (which also swaps in that output's DSP profile); a
    /// replugged preferred interface restores itself while the route is
    /// still in its automatic-failover state. Fresh arrivals only notify —
    /// the route never steals — unless nothing is routable.
    private func reconcileDevicePresence(
        previousSelection: String,
        previousUID: String?,
        previouslyKnown: Set<String>
    ) {
        let currentNames = Set(devices.map(\.name))
        let firstEnumeration = previouslyKnown.isEmpty
        let added = currentNames.subtracting(previouslyKnown)
        let removed = previouslyKnown.subtracting(currentNames)
        knownDeviceNames = currentNames
        guard !firstEnumeration else { return }

        if !previousSelection.isEmpty,
           removed.contains(previousSelection),
           selectedDevice != previousSelection {
            if !routeAutoFailedOver {
                preferredOutputDeviceName = previousSelection
                preferredOutputDeviceUID = previousUID
            }
            routeAutoFailedOver = true
            if selectedDevice.isEmpty {
                showTransientNotice(
                    "“\(previousSelection)” disconnected — waiting for an audio interface…"
                )
            } else {
                showTransientNotice(
                    "“\(previousSelection)” disconnected — switched to “\(selectedDevice)”"
                )
                pushFailoverRoute()
            }
            return
        }

        if routeAutoFailedOver,
           let preferred = preferredOutputDeviceName,
           added.contains(preferred),
           selectedDevice != preferred {
            let preferredUID = preferredOutputDeviceUID
            routeAutoFailedOver = false
            preferredOutputDeviceName = nil
            preferredOutputDeviceUID = nil
            showTransientNotice("“\(preferred)” reconnected — switching back")
            programmaticDeviceSelection = preferred
            selectedDevice = preferred
            applyOutputRoute(
                deviceName: preferred,
                deviceUID: preferredUID,
                profileID: nil
            )
            return
        }

        guard !added.isEmpty else { return }
        if selectedDevice.isEmpty {
            if let target = physicalOutputDevices.first(where: { $0.is_default })
                ?? physicalOutputDevices.first {
                routeAutoFailedOver = false
                showTransientNotice("“\(target.name)” connected — using it for output")
                programmaticDeviceSelection = target.name
                selectedDevice = target.name
                applyOutputRoute(
                    deviceName: target.name,
                    deviceUID: target.uid,
                    profileID: nil
                )
            }
        } else {
            let names = added.sorted().joined(separator: ", ")
            showTransientNotice("Connected: \(names) — pick it in Outputs to switch")
        }
    }

    /// Push a route change (device + that output's DSP profile) to the
    /// daemon in one atomic `set_output_route` transaction.
    private func applyOutputRoute(deviceName: String, deviceUID: String?, profileID: String?) {
        _ = beginDaemonMutation()
        deviceMutationGeneration &+= 1
        let mutationGeneration = deviceMutationGeneration
        deviceMutationInFlight = true
        let requestedOutputChannels = min(
            max(halOutputChannels, 1),
            selectedOutputDeviceChannelLimit ?? 32
        )
        if halOutputChannels != requestedOutputChannels {
            programmaticOutputChannelSync = true
            halOutputChannels = requestedOutputChannels
            syncMeterArrays(outputChannels: requestedOutputChannels)
        }
        let previousDevice = lastConfirmedDevice ?? lastDaemonSelectedDevice
        let previousOutputChannels = lastConfirmedOutputChannels
        let baseGeneration = daemonPipelineGeneration
        AudioEngineClient.performMutation(work: {
            let client = AudioEngineClient()
            var response = client.setOutputRoute(
                device: deviceName,
                uid: deviceUID,
                inputChannels: nil,
                outputChannels: requestedOutputChannels,
                profileID: profileID,
                baseGeneration: baseGeneration
            )
            // Mirror apply_configuration: one retry on generation conflict,
            // adopting the daemon's current generation from a fresh status.
            if configBarShouldRetryApplyConfiguration(
                success: response?.success == true,
                daemonError: response?.error,
                mayRetry: true
            ) {
                let status = client.getStatus(reuseConnection: false)
                if let freshGeneration = status.generation {
                    response = client.setOutputRoute(
                        device: deviceName,
                        uid: deviceUID,
                        inputChannels: nil,
                        outputChannels: requestedOutputChannels,
                        profileID: profileID,
                        baseGeneration: UInt64(freshGeneration)
                    )
                }
            }
            return response
        }, completion: { response in
            // Only supersede on a newer device mutation — never gate on the
            // shared status watermark, or an unrelated volume/timing mutation
            // in flight would skip resetting `deviceMutationInFlight` and wedge
            // subsequent Switch clicks.
            guard mutationGeneration == deviceMutationGeneration else { return }
            deviceMutationInFlight = false
            // Adopt the returned generation inline (not via
            // adoptPipelineGeneration) to keep that helper's call sites
            // limited to the atomic configuration actions it covers.
            if let generation = response?.data?["generation"]?.value as? Int,
               generation >= 0 {
                daemonPipelineGeneration = UInt64(generation)
            }
            if response?.success == true {
                lastConfirmedDevice = deviceName
                lastDaemonSelectedDevice = deviceName
                lastConfirmedOutputChannels = requestedOutputChannels
                if let profileID = response?.data?["profile_id"]?.value as? String {
                    liveRouteProfileID = profileID
                }
                liveRouteDeviceUID = deviceUID
                pluginRackRefreshToken += 1
                refreshHalConfig()
                refreshOutputProfiles()
                updateDaemonStatus()
            } else {
                errorMessage = response?.error ?? "Failed to switch output to \(deviceName)"
                showingError = true
                if let previous = previousDevice {
                    programmaticDeviceSelection = previous
                    selectedDevice = previous
                }
                if halOutputChannels != previousOutputChannels {
                    programmaticOutputChannelSync = true
                    halOutputChannels = previousOutputChannels
                    syncMeterArrays(outputChannels: previousOutputChannels)
                }
                loadDevices()
            }
        })
    }

    private func pushFailoverRoute() {
        guard !selectedDevice.isEmpty else { return }
        applyOutputRoute(
            deviceName: selectedDevice,
            deviceUID: uidOfDevice(named: selectedDevice),
            profileID: nil
        )
    }

    // MARK: - Output Profiles (Option B)

    private func refreshOutputProfiles() {
        DispatchQueue.global(qos: .utility).async {
            guard let result = AudioEngineClient().getOutputProfiles() else { return }
            let profiles = (result["profiles"] as? [Any] ?? [])
                .compactMap { $0 as? [String: Any] }
                .compactMap(OutputProfileModel.parse)
            let assignments = (result["assignments"] as? [String: Any] ?? [:])
                .compactMapValues { $0 as? String }
            DispatchQueue.main.async {
                outputProfiles = profiles
                profileAssignments = assignments
                if let current = result["current"] as? [String: Any] {
                    if let profileID = current["profile_id"] as? String {
                        liveRouteProfileID = profileID
                    }
                    if let deviceUID = current["device_uid"] as? String {
                        liveRouteDeviceUID = deviceUID
                    }
                }
            }
        }
    }

    private static let deviceLabelDefaultsKey = "org.spinorama.sotf.configbar.device-labels"

    private func rememberDeviceLabels(from loaded: [AudioEngineClient.AudioDevice]) {
        var labels = knownDeviceLabels
        for device in loaded {
            if let uid = device.uid {
                labels[uid] = device.name
            }
        }
        if labels != knownDeviceLabels {
            knownDeviceLabels = labels
            UserDefaults.standard.set(labels, forKey: Self.deviceLabelDefaultsKey)
        }
    }

    /// Master-list entries: present interfaces plus remembered-but-absent
    /// ones (their profile assignments survive unplug).
    private var outputRouteEntries: [OutputRouteEntry] {
        let knownIDs = Set(outputProfiles.map(\.id))
        // Virtual devices (SotF Virtual Audio, loopback bridges) must never
        // be offered as a route target: routing systemwide output into the
        // virtual input it captures from would create a feedback loop.
        var entries: [OutputRouteEntry] = devices.filter { !isVirtualDevice($0.name) }.map { device in
            let profileID = ConfigBarOutputProfiles.resolveProfileID(
                assignments: profileAssignments,
                uid: device.uid,
                name: device.name,
                knownProfileIDs: knownIDs
            )
            return OutputRouteEntry(
                id: device.uid ?? "name:\(device.name)",
                name: device.name,
                uid: device.uid,
                isDefault: device.is_default,
                channels: device.channels,
                isPresent: true,
                profileID: profileID,
                isLiveRoute: device.name == selectedDevice
            )
        }
        let presentKeys = Set(devices.flatMap { device -> [String] in
            var keys = ["name:\(device.name)"]
            if let uid = device.uid {
                keys.append("uid:\(uid)")
            }
            return keys
        })
        // Identity merge lives in ConfigBarOutputProfiles (pure,
        // tested): the daemon dual-writes uid:+name: keys per device
        // and one box accumulates several uid: keys across USB ports,
        // so iterating raw assignments duplicates rows.
        let rememberedDevices = ConfigBarOutputProfiles.rememberedDevices(
            assignments: profileAssignments,
            presentKeys: presentKeys,
            knownProfileIDs: knownIDs,
            labels: knownDeviceLabels
        )
        // Distinct UIDs can share a display name (same box on another
        // port, or a second unit of the same model): disambiguate
        // with a short UID suffix instead of showing twin rows.
        let rememberedNameCounts = Dictionary(
            grouping: rememberedDevices, by: \.name).mapValues(\.count)
        let remembered: [OutputRouteEntry] = rememberedDevices.compactMap { device in
            // Remembered virtual devices stay excluded for the same reason.
            if isVirtualDevice(device.name) {
                return nil
            }
            var displayName = device.name
            if (rememberedNameCounts[device.name] ?? 0) > 1, let uid = device.uid {
                displayName += " • \(uid.suffix(4))"
            }
            return OutputRouteEntry(
                id: device.key,
                name: displayName,
                uid: device.uid,
                isPresent: false,
                profileID: device.profileID,
                isLiveRoute: false
            )
        }
        entries.append(contentsOf: remembered)
        entries.sort { lhs, rhs in
            if lhs.isLiveRoute != rhs.isLiveRoute { return lhs.isLiveRoute }
            if lhs.isPresent != rhs.isPresent { return lhs.isPresent }
            if lhs.isDefault != rhs.isDefault { return lhs.isDefault }
            return lhs.name.localizedCaseInsensitiveCompare(rhs.name) == .orderedAscending
        }
        return entries
    }

    private func switchOutputRoute(to entry: OutputRouteEntry, profileID: String?) {
        guard entry.isPresent else { return }
        autoRaisedOutputChannels = nil
        outputChannelsManuallyOwned = false
        routeAutoFailedOver = false
        preferredOutputDeviceName = nil
        preferredOutputDeviceUID = nil
        programmaticDeviceSelection = entry.name
        selectedDevice = entry.name
        applyOutputRoute(
            deviceName: entry.name,
            deviceUID: entry.uid,
            profileID: profileID
        )
    }

    private func assignProfile(to entry: OutputRouteEntry, profileID: String) {
        DispatchQueue.global(qos: .utility).async {
            let response = AudioEngineClient().assignOutputProfile(
                deviceUID: entry.uid,
                deviceName: entry.name,
                profileID: profileID
            )
            DispatchQueue.main.async {
                if response?.success == true {
                    refreshOutputProfiles()
                } else {
                    errorMessage = response?.error ?? "Failed to assign profile"
                    showingError = true
                }
            }
        }
    }

    private func saveOutputProfile(
        _ profile: OutputProfileModel,
        completion: @escaping (Bool) -> Void
    ) {
        DispatchQueue.global(qos: .utility).async {
            let response = AudioEngineClient().setOutputProfile(profile.wire())
            DispatchQueue.main.async {
                if response?.success == true {
                    refreshOutputProfiles()
                    completion(true)
                } else {
                    errorMessage = response?.error ?? "Failed to save DSP profile"
                    showingError = true
                    completion(false)
                }
            }
        }
    }

    private func createOutputProfile(named name: String) {
        let profile = OutputProfileModel(
            id: "",
            name: name,
            topology: "rack",
            pluginDicts: [],
            inputChannels: max(1, halOutputChannels),
            outputChannels: max(1, halOutputChannels)
        )
        saveOutputProfile(profile) { _ in }
    }

    private func renameOutputProfile(id: String, name: String) {
        guard var profile = outputProfiles.first(where: { $0.id == id }) else { return }
        profile.name = name
        saveOutputProfile(profile) { _ in }
    }

    private func deleteOutputProfile(id: String) {
        DispatchQueue.global(qos: .utility).async {
            let response = AudioEngineClient().deleteOutputProfile(id)
            DispatchQueue.main.async {
                if response?.success == true {
                    refreshOutputProfiles()
                } else {
                    errorMessage = response?.error ?? "Failed to delete DSP profile"
                    showingError = true
                }
            }
        }
    }

    private func startDeviceRecoveryPolling() {
        guard deviceRecoveryTimer == nil else { return }
        deviceRecoveryTimer = Timer.scheduledTimer(withTimeInterval: 1.0, repeats: true) { _ in
            loadDevices()
        }
    }

    private func stopDeviceRecoveryPolling() {
        deviceRecoveryTimer?.invalidate()
        deviceRecoveryTimer = nil
    }

    private func loadDevices() {
        guard !loadingDevices else { return }
        loadingDevices = true
        let statusGeneration = statusWatermark.generation

        DispatchQueue.global(qos: .utility).async {
            var loadedDevices = AudioEngineClient().listDevices()
            let status = AudioEngineClient().getStatus()
            if loadedDevices.isEmpty {
                loadedDevices = detectOutputDevicesViaCoreAudio()
            }
            // Overlay stable CoreAudio UIDs (the daemon enumerates through
            // cpal, which has no persistent-identity concept).
            let uidsByName = coreAudioUIDsByName()
            if !uidsByName.isEmpty {
                loadedDevices = loadedDevices.map { device in
                    var device = device
                    if device.uid == nil {
                        device.uid = uidsByName[device.name]
                    }
                    return device
                }
            }

            DispatchQueue.main.async {
                loadingDevices = false
                guard acceptsStatusSnapshot(statusGeneration) else { return }
                let previousSelection = selectedDevice
                let previousUID = physicalOutputDevices.first { $0.name == selectedDevice }?.uid
                let previouslyKnown = knownDeviceNames
                devices = loadedDevices
                rememberDeviceLabels(from: loadedDevices)
                applyLoadedDevices(daemonSelectedDevice: status.selectedDevice)
                applyDaemonStatus(status, snapshotGeneration: statusGeneration)
                reconcileDevicePresence(
                    previousSelection: previousSelection,
                    previousUID: previousUID,
                    previouslyKnown: previouslyKnown
                )
            }
        }
    }

    private func applyLoadedDevices(daemonSelectedDevice: String? = nil) {
        // Filter out virtual devices for output selection
        let physicalDevices = physicalOutputDevices
        let previousDevice = selectedDevice
        var selectedFromDaemon = false

        if physicalDevices.isEmpty {
            selectedDevice = ""
            startDeviceRecoveryPolling()
            return
        }

        stopDeviceRecoveryPolling()

        if let daemonSelectedDevice,
           !daemonSelectedDevice.isEmpty,
           !isVirtualDevice(daemonSelectedDevice),
           physicalDevices.contains(where: { $0.name == daemonSelectedDevice }) {
            programmaticDeviceSelection = daemonSelectedDevice
            selectedDevice = daemonSelectedDevice
            lastDaemonSelectedDevice = daemonSelectedDevice
            lastConfirmedDevice = daemonSelectedDevice
            selectedFromDaemon = true
        } else if let lastDaemonSelectedDevice,
                  physicalDevices.contains(where: { $0.name == lastDaemonSelectedDevice }) {
            programmaticDeviceSelection = lastDaemonSelectedDevice
            selectedDevice = lastDaemonSelectedDevice
            lastConfirmedDevice = lastDaemonSelectedDevice
            selectedFromDaemon = true
        } else if let physicalDefault = physicalDevices.first(where: { $0.is_default }) {
            selectedDevice = physicalDefault.name
        } else if !previousDevice.isEmpty,
                  physicalDevices.contains(where: { $0.name == previousDevice }) {
            selectedDevice = previousDevice
        } else if let firstPhysical = physicalDevices.first {
            // Use the first physical device
            selectedDevice = firstPhysical.name
        } else {
            selectedDevice = ""
        }

        if lastConfirmedDevice == nil, !selectedDevice.isEmpty {
            // Before the first successful status response, the selected
            // physical default is the safest rollback target for a rejected
            // user device mutation.
            lastConfirmedDevice = selectedDevice
        }

        syncOutputChannelsToSelectedDevice(applyChange: !selectedFromDaemon)
    }

    /// Keep the applied output-channel count in step with the live chain.
    /// Raise it when the chain needs more (e.g. an upmixer set to 5.1.4
    /// needs 10) and the selected interface can provide it, so the Audio
    /// Output picker reflects the chain instead of sitting at the
    /// 2-channel default. When the wide plugin is removed again, lower
    /// back — but only a count this function itself raised: a manual
    /// picker choice clears `autoRaisedOutputChannels` and is never
    /// overridden. Leaving the raised count in place after removal kept
    /// the pipeline running 16-wide on stereo content, which mis-sized
    /// the monitor taps and distorted playback until a manual reset.
    private func syncOutputChannelsToChainRequirement(_ chainRequired: Int) {
        guard let target = configBarChainChannelTarget(
            chainRequired: chainRequired,
            current: halOutputChannels,
            autoRaised: autoRaisedOutputChannels,
            manuallyOwned: outputChannelsManuallyOwned,
            deviceLimit: selectedOutputDeviceChannelLimit
        ) else { return }
        autoRaisedOutputChannels = target > halOutputChannels ? target : nil
        programmaticOutputChannelSync = true
        halOutputChannels = target
        syncMeterArrays(outputChannels: target)
        applyHALConfiguration()
    }

    private func syncOutputChannelsToSelectedDevice(applyChange: Bool) {
        guard let limit = selectedOutputDeviceChannelLimit else { return }
        guard halOutputChannels > limit else { return }

        // This state write is always programmatic. When applyChange is true,
        // apply the combined channel configuration below and suppress the
        // Picker's onChange callback so the daemon receives one command.
        programmaticOutputChannelSync = true
        halOutputChannels = limit
        if applyChange {
            applyHALConfiguration()
        }
    }

    /// Enumerate output devices directly through CoreAudio when the daemon is not reachable.
    private func detectOutputDevicesViaCoreAudio() -> [AudioEngineClient.AudioDevice] {
        var propertyAddress = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyDevices,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )

        var dataSize: UInt32 = 0
        var status = AudioObjectGetPropertyDataSize(
            AudioObjectID(kAudioObjectSystemObject),
            &propertyAddress,
            0,
            nil,
            &dataSize
        )

        guard status == noErr else {
            print("Failed to get CoreAudio device list size: \(status)")
            return []
        }

        let deviceCount = Int(dataSize) / MemoryLayout<AudioDeviceID>.size
        var deviceIDs = [AudioDeviceID](repeating: 0, count: deviceCount)

        status = AudioObjectGetPropertyData(
            AudioObjectID(kAudioObjectSystemObject),
            &propertyAddress,
            0,
            nil,
            &dataSize,
            &deviceIDs
        )

        guard status == noErr else {
            print("Failed to get CoreAudio device list: \(status)")
            return []
        }

        let defaultOutputDevice = getDefaultOutputDeviceID()
        var outputDevices: [AudioEngineClient.AudioDevice] = []
        var seenNames = Set<String>()

        for deviceID in deviceIDs {
            let channels = getOutputChannelCount(deviceID: deviceID)
            guard channels > 0,
                  let name = getDeviceName(deviceID: deviceID),
                  !seenNames.contains(name) else {
                continue
            }

            seenNames.insert(name)
            outputDevices.append(AudioEngineClient.AudioDevice(
                name: name,
                is_default: deviceID == defaultOutputDevice,
                channels: channels,
                sample_rate: getNominalSampleRate(deviceID: deviceID)
            ))
        }

        return outputDevices
    }

    private func getDefaultOutputDeviceID() -> AudioDeviceID {
        var propertyAddress = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyDefaultOutputDevice,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )

        var deviceID = AudioDeviceID(0)
        var dataSize = UInt32(MemoryLayout<AudioDeviceID>.size)
        let status = AudioObjectGetPropertyData(
            AudioObjectID(kAudioObjectSystemObject),
            &propertyAddress,
            0,
            nil,
            &dataSize,
            &deviceID
        )

        return status == noErr ? deviceID : AudioDeviceID(0)
    }

    private func getOutputChannelCount(deviceID: AudioDeviceID) -> Int {
        var propertyAddress = AudioObjectPropertyAddress(
            mSelector: kAudioDevicePropertyStreamConfiguration,
            mScope: kAudioDevicePropertyScopeOutput,
            mElement: kAudioObjectPropertyElementMain
        )

        var dataSize: UInt32 = 0
        var status = AudioObjectGetPropertyDataSize(
            deviceID,
            &propertyAddress,
            0,
            nil,
            &dataSize
        )

        guard status == noErr, dataSize >= UInt32(MemoryLayout<AudioBufferList>.size) else {
            return 0
        }

        let bufferListPointer = UnsafeMutableRawPointer.allocate(
            byteCount: Int(dataSize),
            alignment: MemoryLayout<AudioBufferList>.alignment
        )
        defer { bufferListPointer.deallocate() }

        status = AudioObjectGetPropertyData(
            deviceID,
            &propertyAddress,
            0,
            nil,
            &dataSize,
            bufferListPointer
        )

        guard status == noErr else {
            return 0
        }

        let audioBufferList = bufferListPointer.bindMemory(to: AudioBufferList.self, capacity: 1)
        return UnsafeMutableAudioBufferListPointer(audioBufferList)
            .reduce(0) { $0 + Int($1.mNumberChannels) }
    }

    private func getNominalSampleRate(deviceID: AudioDeviceID) -> Int? {
        var propertyAddress = AudioObjectPropertyAddress(
            mSelector: kAudioDevicePropertyNominalSampleRate,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )

        var sampleRate = Float64(0)
        var dataSize = UInt32(MemoryLayout<Float64>.size)
        let status = AudioObjectGetPropertyData(
            deviceID,
            &propertyAddress,
            0,
            nil,
            &dataSize,
            &sampleRate
        )

        return status == noErr && sampleRate > 0 ? Int(sampleRate.rounded()) : nil
    }

    /// Get the name of an audio device by its ID
    private func getDeviceName(deviceID: AudioDeviceID) -> String? {
        var propertyAddress = AudioObjectPropertyAddress(
            mSelector: kAudioDevicePropertyDeviceNameCFString,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )

        var name: Unmanaged<CFString>?
        var dataSize = UInt32(MemoryLayout<Unmanaged<CFString>?>.size)

        let status = withUnsafeMutablePointer(to: &name) { namePtr in
            AudioObjectGetPropertyData(
                deviceID,
                &propertyAddress,
                0,
                nil,
                &dataSize,
                namePtr
            )
        }

        if status == noErr, let cfName = name?.takeRetainedValue() {
            return cfName as String
        }
        return nil
    }

    private func getDeviceUID(deviceID: AudioDeviceID) -> String? {
        var propertyAddress = AudioObjectPropertyAddress(
            mSelector: kAudioDevicePropertyDeviceUID,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )

        var uid: Unmanaged<CFString>?
        var dataSize = UInt32(MemoryLayout<Unmanaged<CFString>?>.size)

        let status = withUnsafeMutablePointer(to: &uid) { uidPtr in
            AudioObjectGetPropertyData(
                deviceID,
                &propertyAddress,
                0,
                nil,
                &dataSize,
                uidPtr
            )
        }

        if status == noErr, let cfUID = uid?.takeRetainedValue() {
            return cfUID as String
        }
        return nil
    }

    /// Map output device names to stable CoreAudio persistent UIDs. Names
    /// shared by multiple devices (same-model interfaces) are skipped so
    /// callers fall back to name matching instead of adopting an ambiguous
    /// identity.
    private func coreAudioUIDsByName() -> [String: String] {
        var propertyAddress = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyDevices,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )

        var dataSize: UInt32 = 0
        guard AudioObjectGetPropertyDataSize(
            AudioObjectID(kAudioObjectSystemObject),
            &propertyAddress,
            0,
            nil,
            &dataSize
        ) == noErr else {
            return [:]
        }

        let deviceCount = Int(dataSize) / MemoryLayout<AudioDeviceID>.size
        var deviceIDs = [AudioDeviceID](repeating: 0, count: deviceCount)
        guard AudioObjectGetPropertyData(
            AudioObjectID(kAudioObjectSystemObject),
            &propertyAddress,
            0,
            nil,
            &dataSize,
            &deviceIDs
        ) == noErr else {
            return [:]
        }

        var namesByUID: [String: String] = [:]
        var ambiguousNames = Set<String>()
        for deviceID in deviceIDs {
            guard getOutputChannelCount(deviceID: deviceID) > 0,
                  let name = getDeviceName(deviceID: deviceID),
                  let uid = getDeviceUID(deviceID: deviceID) else {
                continue
            }
            if namesByUID.values.contains(name) || ambiguousNames.contains(name) {
                ambiguousNames.insert(name)
                namesByUID = namesByUID.filter { $0.value != name }
            } else {
                namesByUID[uid] = name
            }
        }
        return Dictionary(
            uniqueKeysWithValues: namesByUID.map { ($1, $0) }
        )
    }

    /// Send an `apply_configuration` patch, retrying once after a generation
    /// conflict. A conflict means the daemon committed a newer pipeline (cold
    /// start, driver reconfigure, another client) after this UI read its
    /// generation; the requested values stay valid against fresh state, so
    /// refresh the generation and resend once instead of surfacing a
    /// mismatch. All other failures complete immediately for rollback.
    private func sendApplyConfiguration(
        _ fields: [String: Any],
        mayRetry: Bool = true,
        completion: @escaping (AudioEngineClient.Response?) -> Void
    ) {
        var command = fields
        command["command"] = "apply_configuration"
        if let daemonPipelineGeneration {
            command["base_generation"] = daemonPipelineGeneration
        }
        client.sendCommandAsync(command) { response in
            if configBarShouldRetryApplyConfiguration(
                success: response?.success == true,
                daemonError: response?.error,
                mayRetry: mayRetry
            ) {
                let systemOut = StatusBarController.querySystemDefaultOutput()
        systemOutputIsSotF = systemOut.isSotF
        currentSystemOutputName = systemOut.name

        AudioEngineClient.pollStatus { status, reachable in
                    guard reachable else {
                        completion(response)
                        return
                    }
                    daemonPipelineGeneration = status.generation
        daemonMuted = status.muted
        daemonPipelineRecovery = status.pipelineRecovery
                    sendApplyConfiguration(fields, mayRetry: false, completion: completion)
                }
                return
            }
            completion(response)
        }
    }

    private func applyHALConfiguration() {
        // Validate channel configuration
        guard halInputChannels >= 1 && halInputChannels <= 32 else {
            errorMessage = "Invalid input channel count: \(halInputChannels). Must be between 1 and 32."
            showingError = true
            return
        }

        guard halOutputChannels >= 1 && halOutputChannels <= 32 else {
            errorMessage = "Invalid output channel count: \(halOutputChannels). Must be between 1 and 32."
            showingError = true
            return
        }

        let requestedInputChannels = halInputChannels
        let requestedOutputChannels = halOutputChannels
        let previousInputChannels = lastConfirmedInputChannels
        let previousOutputChannels = lastConfirmedOutputChannels
        _ = beginDaemonMutation()
        channelMutationGeneration &+= 1
        let mutationGeneration = channelMutationGeneration
        channelMutationInFlight = true

        let fields: [String: Any] = [
            "input_channels": requestedInputChannels,
            "output_channels": requestedOutputChannels
        ]

        sendApplyConfiguration(fields) { response in
            guard mutationGeneration == channelMutationGeneration else { return }
            channelMutationInFlight = false
            adoptPipelineGeneration(from: response)
            if response?.success == true {
                lastConfirmedInputChannels = requestedInputChannels
                lastConfirmedOutputChannels = requestedOutputChannels
                print("✅ HAL configuration applied: \(requestedOutputChannels)ch out")
            } else {
                errorMessage = response?.error ?? "Failed to communicate with daemon. Please ensure the daemon is running."
                showingError = true
                if halInputChannels != previousInputChannels {
                    programmaticInputChannelSync = true
                    halInputChannels = previousInputChannels
                }
                if halOutputChannels != previousOutputChannels {
                    programmaticOutputChannelSync = true
                    halOutputChannels = previousOutputChannels
                }
                syncMeterArrays(
                    inputChannels: previousInputChannels,
                    outputChannels: previousOutputChannels
                )
            }
        }
    }

    private func loadPluginConfig() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.json]
        panel.allowsMultipleSelection = false
        panel.message = "Select plugin configuration file"

        if panel.runModal() == .OK, let url = panel.url {
            loadingPluginConfiguration = true
            submitPluginConfig(url: url, baseGeneration: daemonPipelineGeneration, mayRetry: true)
        }
    }

    private func submitPluginConfig(
        url: URL,
        baseGeneration: UInt64?,
        mayRetry: Bool
    ) {
        var command: [String: Any] = [
            "command": "load_plugin_artifact_path",
            "path": url.path
        ]
        if let baseGeneration {
            command["base_generation"] = baseGeneration
        }
        client.sendCommandAsync(command) { response in
            if response?.success == true {
                loadingPluginConfiguration = false
                print("✅ Plugin configuration loaded from: \(url.path)")
                pluginRackRefreshToken += 1
                updateDaemonStatus()
                return
            }

            if mayRetry, isConfigBarGenerationConflict(response?.error) {
                let systemOut = StatusBarController.querySystemDefaultOutput()
        systemOutputIsSotF = systemOut.isSotF
        currentSystemOutputName = systemOut.name

        AudioEngineClient.pollStatus { status, reachable in
                    guard reachable else {
                        loadingPluginConfiguration = false
                        errorMessage = "The pipeline changed and the daemon could not be refreshed. Reconnect and retry."
                        showingError = true
                        return
                    }
                    daemonPipelineGeneration = status.generation
        daemonMuted = status.muted
        daemonPipelineRecovery = status.pipelineRecovery
                    pluginRackRefreshToken += 1
                    submitPluginConfig(
                        url: url,
                        baseGeneration: status.generation,
                        mayRetry: false
                    )
                }
                return
            }

            loadingPluginConfiguration = false
            errorMessage = configBarMutationErrorMessage(
                daemonError: response?.error,
                fallback: "Failed to apply plugin configuration"
            )
            showingError = true
        }
    }

    private func savePluginConfig() {
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.json]
        panel.nameFieldStringValue = "sotf_systemwide_plugins.json"
        panel.message = "Save plugin configuration"

        if panel.runModal() == .OK, let url = panel.url {
            savingPluginConfiguration = true
            DispatchQueue.global(qos: .utility).async {
                let saveClient = AudioEngineClient()
                let pipeline = saveClient.getPluginPipeline()
                let available = pipeline?.graph == nil
                    ? (saveClient.getAvailablePlugins() ?? [])
                    : []
                DispatchQueue.main.async {
                    guard let pipeline else {
                        savingPluginConfiguration = false
                        errorMessage = "Failed to retrieve current plugin list from daemon"
                        showingError = true
                        return
                    }
                    do {
                        let artifact: Any
                        if let graph = pipeline.graph {
                            artifact = ["graph": graph.artifact]
                        } else {
                            guard let preset = appGpuiPreset(
                                from: pipeline.plugins,
                                available: available
                            ) else {
                                throw NSError(
                                    domain: "SotFConfigBar",
                                    code: 1,
                                    userInfo: [NSLocalizedDescriptionKey: "The current chain contains a plugin type this configuration format cannot represent."]
                                )
                            }
                            artifact = preset
                        }
                        let data = try JSONSerialization.data(
                            withJSONObject: artifact,
                            options: .prettyPrinted
                        )
                        try data.write(to: url)
                        print("✅ Plugin configuration saved to: \(url.path)")
                    } catch {
                        errorMessage = "Failed to save configuration: \(error.localizedDescription)"
                        showingError = true
                    }
                    savingPluginConfiguration = false
                }
            }
        }
    }

    private func appGpuiPreset(
        from plugins: [[String: Any]],
        available: [AvailablePlugin]
    ) -> [String: Any]? {
        let defaultsByType = Dictionary(uniqueKeysWithValues: available.map { ($0.type_, $0.defaultParameters) })

        let unsupportedTypes = plugins.compactMap { plugin -> String? in
            guard let type = plugin["plugin_type"] as? String else {
                return "<missing plugin_type>"
            }
            guard isSystemPluginType(type) || engineTypeToAppGpuiSettingsVariant[type] != nil else {
                return type
            }
            return nil
        }
        guard unsupportedTypes.isEmpty else {
            print("Cannot save unsupported plugin types: \(unsupportedTypes.joined(separator: ", "))")
            return nil
        }

        let records = plugins.enumerated().compactMap { index, plugin in
            appGpuiPluginRecord(from: plugin, id: index, defaultsByType: defaultsByType)
        }

        return [
            "version": 2,
            "plugins": records,
        ]
    }

    private func appGpuiPluginRecord(
        from plugin: [String: Any],
        id: Int,
        defaultsByType: [String: [String: Any]]
    ) -> [String: Any]? {
        guard let type = plugin["plugin_type"] as? String,
              !isSystemPluginType(type),
              let variant = engineTypeToAppGpuiSettingsVariant[type] else {
            return nil
        }

        var parameters = defaultsByType[type] ?? [:]
        if let currentParameters = plugin["parameters"] as? [String: Any] {
            for (key, value) in currentParameters {
                parameters[key] = value
            }
        }

        var record: [String: Any] = [
            "id": id,
            "enabled": true,
            "settings": [variant: parameters],
            "permanent": false,
            "plugin_type": type,
            "parameters": parameters,
        ]

        if let name = plugin["name"] as? String, !name.isEmpty {
            record["name"] = name
        }

        return record
    }

    private func isSystemPluginType(_ type: String) -> Bool {
        return type == "hal_input"
            || type == "hal_output"
            || type == "loudness_monitor"
            || type == "spectrum_analyzer"
    }

    // MARK: - Encryption Methods

    private func setEncryption(enabled: Bool) {
        encryptionError = nil
        let statusGeneration = beginDaemonMutation()
        client.sendCommandAsync(["command": "set_encryption", "enabled": enabled]) { response in
            guard acceptsStatusSnapshot(statusGeneration) else { return }
            if response?.success == true {
                print("✅ Encryption \(enabled ? "enabled" : "disabled")")
                if let data = response?.data,
                   let state = data["transport_state"]?.value as? String,
                   state != "synced" && state != "not_applicable" {
                    encryptionError = data["transport_error"]?.value as? String
                        ?? "Encryption state is pending HAL transport synchronization"
                }
                refreshEncryptionStatus()
            } else {
                encryptionError = response?.error ?? "Failed to \(enabled ? "enable" : "disable") encryption"
                // Revert the toggle state without feeding the failure back
                // through the Toggle's onChange handler.
                encryptionToggleGuard.markProgrammaticChange()
                encryptionEnabled = !enabled
            }
        }
    }

    private func rotateEncryptionKey() {
        encryptionError = nil
        let statusGeneration = beginDaemonMutation()

        client.sendCommandAsync(["command": "rotate_encryption_key"]) { response in
            guard acceptsStatusSnapshot(statusGeneration) else { return }
            if response?.success == true {
                print("✅ Encryption key rotated")
                if let data = response?.data,
                   let state = data["transport_state"]?.value as? String,
                   state != "synced" && state != "not_applicable" {
                    encryptionError = data["transport_error"]?.value as? String
                        ?? "Rotated key is pending HAL transport synchronization"
                }
                refreshEncryptionStatus()
            } else {
                encryptionError = response?.error ?? "Failed to rotate encryption key"
            }
        }
    }

    private func refreshEncryptionStatus() {
        DispatchQueue.global(qos: .utility).async {
            let status = AudioEngineClient().getEncryptionStatus()

            DispatchQueue.main.async {
                if let status = status {
                    if encryptionEnabled != status.enabled {
                        encryptionToggleGuard.markProgrammaticChange()
                        encryptionEnabled = status.enabled
                    }
                    encryptionFingerprint = status.fingerprint
                    if status.transportState != "synced",
                       status.transportState != "not_applicable" {
                        encryptionError = status.transportError
                            ?? "Encryption state is not synchronized with the HAL transport"
                    } else {
                        encryptionError = nil
                    }
                } else {
                    // Daemon might not be running
                    encryptionFingerprint = ""
                }
            }
        }
    }

    // MARK: - HAL Configuration Methods

    private func refreshHalConfig() {
        halConfigError = nil
        let statusGeneration = statusWatermark.generation

        DispatchQueue.global(qos: .utility).async {
            let config = AudioEngineClient().getHalConfig()

            DispatchQueue.main.async {
                guard acceptsStatusSnapshot(statusGeneration) else { return }
                if let config = config {
                    halConfig = config
                    // Update UI to match actual values
                    if config.actualSampleRate != 0 && selectedSampleRate != config.actualSampleRate {
                        programmaticSampleRateSync = true
                        selectedSampleRate = config.actualSampleRate
                    }
                    if config.actualBufferFrames != 0 && selectedBufferFrames != config.actualBufferFrames {
                        programmaticBufferFramesSync = true
                        selectedBufferFrames = config.actualBufferFrames
                    }
                    if config.channelCount != 0, !channelMutationInFlight {
                        let confirmedChannels = min(max(Int(config.channelCount), 1), 32)
                        lastConfirmedInputChannels = confirmedChannels
                        if halInputChannels != confirmedChannels {
                            programmaticInputChannelSync = true
                            halInputChannels = confirmedChannels
                            syncMeterArrays(inputChannels: confirmedChannels)
                        }
                    }
                } else {
                    halConfigError = "Failed to get HAL config (daemon may not be running)"
                }
            }
        }
    }

    private func setSampleRate(_ rate: UInt32) {
        halConfigError = nil
        let statusGeneration = beginDaemonMutation()
        let fields: [String: Any] = [
            "sample_rate": rate,
        ]
        sendApplyConfiguration(fields) { response in
            guard acceptsStatusSnapshot(statusGeneration) else { return }
            adoptPipelineGeneration(from: response)
            if response?.success == true {
                print("Sample rate set to \(rate) Hz")
                refreshHalConfig()
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) {
                    refreshHalConfig()
                }
            } else {
                halConfigError = response?.error ?? "Failed to set sample rate"
                programmaticSampleRateSync = true
                selectedSampleRate = halConfig.actualSampleRate != 0 ? halConfig.actualSampleRate : 48000
            }
        }
    }

    private func setBufferFrames(_ frames: UInt32) {
        halConfigError = nil
        let statusGeneration = beginDaemonMutation()
        let fields: [String: Any] = [
            "buffer_frames": frames,
        ]
        sendApplyConfiguration(fields) { response in
            guard acceptsStatusSnapshot(statusGeneration) else { return }
            adoptPipelineGeneration(from: response)
            if response?.success == true {
                print("Buffer frames set to \(frames)")
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) {
                    refreshHalConfig()
                }
            } else {
                halConfigError = response?.error ?? "Failed to set buffer frames"
                programmaticBufferFramesSync = true
                selectedBufferFrames = halConfig.actualBufferFrames != 0 ? halConfig.actualBufferFrames : 512
            }
        }
    }

    /// Get display info for config status code
    private func configStatusDisplay(_ status: UInt32) -> (icon: String, text: String, color: Color) {
        switch status {
        case 0:
            return ("clock", "Pending...", .orange)
        case 1:
            return ("checkmark.circle", "Accepted", .green)
        case 2:
            return ("arrow.triangle.2.circlepath", "Negotiated", .blue)
        case 3:
            return ("xmark.circle", "Error", .red)
        default:
            return ("questionmark.circle", "Unknown", .secondary)
        }
    }
}
