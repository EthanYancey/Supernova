import CoreGraphics
import CoreVideo
import Foundation
import VisionKit

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(1)
}

func readExactly(_ handle: FileHandle, _ count: Int) -> Data? {
    var data = Data()
    while data.count < count {
        guard let chunk = try? handle.read(upToCount: count - data.count), !chunk.isEmpty else {
            return nil
        }
        data.append(chunk)
    }
    return data
}

func analyzeTranscript(_ analyzer: ImageAnalyzer, rgba: Data, width: Int, height: Int) async throws -> String {
    let expected = width * height * 4
    guard dataCount(rgba, expected) else {
        throw NSError(domain: "supernova.vision", code: 1, userInfo: [NSLocalizedDescriptionKey: "RGBA byte length mismatch: expected \(expected), got \(rgba.count)"])
    }
    var optionalBuffer: CVPixelBuffer?
    let attributes = [kCVPixelBufferIOSurfacePropertiesKey as String: [:]] as CFDictionary
    var status = CVPixelBufferCreate(kCFAllocatorDefault, width, height, kCVPixelFormatType_32BGRA as OSType, attributes, &optionalBuffer)
    if status != kCVReturnSuccess {
        status = CVPixelBufferCreate(kCFAllocatorDefault, width, height, kCVPixelFormatType_32BGRA as OSType, nil, &optionalBuffer)
    }
    guard status == kCVReturnSuccess, let pixelBuffer = optionalBuffer else {
        throw NSError(domain: "supernova.vision", code: 2, userInfo: [NSLocalizedDescriptionKey: "unable to create pixel buffer: \(status)"])
    }
    CVPixelBufferLockBaseAddress(pixelBuffer, [])
    defer { CVPixelBufferUnlockBaseAddress(pixelBuffer, []) }
    guard let baseAddress = CVPixelBufferGetBaseAddress(pixelBuffer) else {
        throw NSError(domain: "supernova.vision", code: 3, userInfo: [NSLocalizedDescriptionKey: "unable to access pixel buffer"])
    }
    let base = baseAddress.assumingMemoryBound(to: UInt8.self)
    let stride = CVPixelBufferGetBytesPerRow(pixelBuffer)
    rgba.withUnsafeBytes { raw in
        let source = raw.bindMemory(to: UInt8.self)
        for y in 0..<height {
            for x in 0..<width {
                let src = y * width * 4 + x * 4
                let dst = y * stride + x * 4
                base[dst] = source[src + 2]
                base[dst + 1] = source[src + 1]
                base[dst + 2] = source[src]
                base[dst + 3] = source[src + 3]
            }
        }
    }
    var configuration = ImageAnalyzer.Configuration(.text)
    configuration.locales = ["zh-Hans", "en-US"]
    return try await analyzer.analyze(pixelBuffer, orientation: .up, configuration: configuration).transcript
}

func dataCount(_ data: Data, _ expected: Int) -> Bool { data.count == expected }

func transcriptResults(_ transcript: String) -> [[String: Any]] {
    var results: [[String: Any]] = []
    for rawLine in transcript.split(whereSeparator: \.isNewline) {
        var remaining = Substring(rawLine.trimmingCharacters(in: .whitespacesAndNewlines))
        while !remaining.isEmpty && results.count < 128 {
            let chunk = String(remaining.prefix(512))
            remaining = remaining.dropFirst(chunk.count)
            results.append([
                "text": chunk,
                "confidence": 0.5,
                "x": 0.0,
                "y": 0.0,
                "width": 1.0,
                "height": 1.0,
            ])
        }
        if results.count == 128 { break }
    }
    return results
}

func runWorker() async throws {
    guard ImageAnalyzer.isSupported else { fail("VisionKit text analysis is unavailable") }
    let analyzer = ImageAnalyzer()
    while true {
        guard let header = readExactly(FileHandle.standardInput, 8) else { return }
        let width = Int(header.prefix(4).withUnsafeBytes { $0.loadUnaligned(as: UInt32.self).bigEndian })
        let height = Int(header.suffix(4).withUnsafeBytes { $0.loadUnaligned(as: UInt32.self).bigEndian })
        guard width > 0, height > 0, width <= 16_384, height <= 16_384 else {
            fail("worker frame dimensions are invalid")
        }
        let byteCount = width * height * 4
        guard let rgba = readExactly(FileHandle.standardInput, byteCount) else { fail("worker RGBA frame is truncated") }
        let response: Data
        do {
            response = try JSONSerialization.data(withJSONObject: transcriptResults(try await analyzeTranscript(analyzer, rgba: rgba, width: width, height: height)), options: [.sortedKeys])
        } catch {
            response = try JSONSerialization.data(withJSONObject: ["error": String(describing: error)], options: [.sortedKeys])
        }
        guard response.count <= 1_048_576 else { fail("Vision OCR output exceeds 1 MiB limit") }
        var length = UInt32(response.count).bigEndian
        FileHandle.standardOutput.write(Data(bytes: &length, count: 4))
        FileHandle.standardOutput.write(response)
    }
}

func runOneshot(_ arguments: ArraySlice<String>) async throws {
    guard ImageAnalyzer.isSupported else { fail("VisionKit text analysis is unavailable") }
    var rgbaPath: String?
    var width: Int?
    var height: Int?
    var remaining = Array(arguments)
    while !remaining.isEmpty {
        let key = remaining.removeFirst()
        guard !remaining.isEmpty else { fail("missing value for \(key)") }
        let value = remaining.removeFirst()
        switch key {
        case "--rgba": rgbaPath = value
        case "--width": width = Int(value)
        case "--height": height = Int(value)
        default: fail("unsupported argument: \(key)")
        }
    }
    guard let rgbaPath, let width, let height, width > 0, height > 0, width <= 16_384, height <= 16_384 else {
        fail("usage: supernova-vision-ocr --rgba FILE --width N --height N")
    }
    let rgba = rgbaPath == "-" ? FileHandle.standardInput.readDataToEndOfFile() : try Data(contentsOf: URL(fileURLWithPath: rgbaPath))
    let transcript = try await analyzeTranscript(ImageAnalyzer(), rgba: rgba, width: width, height: height)
    let output = try JSONSerialization.data(withJSONObject: transcriptResults(transcript), options: [.sortedKeys])
    guard output.count <= 1_048_576 else { fail("Vision OCR output exceeds 1 MiB limit") }
    FileHandle.standardOutput.write(output)
}

@main
struct VisionOcrHelper {
    static func main() async {
        do {
            if CommandLine.arguments.dropFirst().contains("--worker") {
                try await runWorker()
            } else {
                try await runOneshot(CommandLine.arguments.dropFirst())
            }
        } catch {
            fail("VisionKit OCR failed: \(String(describing: error))")
        }
    }
}
