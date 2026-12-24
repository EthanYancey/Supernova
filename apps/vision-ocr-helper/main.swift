import CoreGraphics
import CoreVideo
import Foundation
import VisionKit

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(1)
}

func run() async throws {
    var rgbaPath: String?
    var width: Int?
    var height: Int?
    var arguments = Array(CommandLine.arguments.dropFirst())
    while !arguments.isEmpty {
        let key = arguments.removeFirst()
        guard !arguments.isEmpty else { fail("missing value for \(key)") }
        let value = arguments.removeFirst()
        switch key {
        case "--rgba": rgbaPath = value
        case "--width": width = Int(value)
        case "--height": height = Int(value)
        default: fail("unsupported argument: \(key)")
        }
    }
    guard let rgbaPath, let width, let height, width > 0, height > 0 else {
        fail("usage: supernova-vision-ocr --rgba FILE --width N --height N")
    }
    guard width <= 16_384, height <= 16_384 else { fail("frame dimensions exceed 16384 limit") }
    guard ImageAnalyzer.isSupported else { fail("VisionKit text analysis is unavailable") }

    let data = rgbaPath == "-"
        ? FileHandle.standardInput.readDataToEndOfFile()
        : try Data(contentsOf: URL(fileURLWithPath: rgbaPath))
    let expected = width * height * 4
    guard data.count == expected else {
        fail("RGBA byte length mismatch: expected \(expected), got \(data.count)")
    }

    var optionalBuffer: CVPixelBuffer?
    let attributes = [kCVPixelBufferIOSurfacePropertiesKey as String: [:]] as CFDictionary
    var status = CVPixelBufferCreate(
        kCFAllocatorDefault,
        width,
        height,
        kCVPixelFormatType_32BGRA as OSType,
        attributes,
        &optionalBuffer
    )
    if status != kCVReturnSuccess {
        status = CVPixelBufferCreate(
            kCFAllocatorDefault,
            width,
            height,
            kCVPixelFormatType_32BGRA as OSType,
            nil,
            &optionalBuffer
        )
    }
    guard status == kCVReturnSuccess, let pixelBuffer = optionalBuffer else {
        fail("unable to create IOSurface pixel buffer: \(status)")
    }
    CVPixelBufferLockBaseAddress(pixelBuffer, [])
    defer { CVPixelBufferUnlockBaseAddress(pixelBuffer, []) }
    guard let baseAddress = CVPixelBufferGetBaseAddress(pixelBuffer) else {
        fail("unable to access IOSurface pixel buffer")
    }
    let base = baseAddress.assumingMemoryBound(to: UInt8.self)
    let stride = CVPixelBufferGetBytesPerRow(pixelBuffer)
    data.withUnsafeBytes { raw in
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
    let analysis = try await ImageAnalyzer().analyze(
        pixelBuffer,
        orientation: .up,
        configuration: configuration
    )
    let transcript = analysis.transcript.trimmingCharacters(in: .whitespacesAndNewlines)
    var results: [[String: Any]] = []
    for rawLine in transcript.split(whereSeparator: \.isNewline) {
        let line = rawLine.trimmingCharacters(in: .whitespacesAndNewlines)
        var remaining = Substring(line)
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
    let output = try JSONSerialization.data(withJSONObject: results, options: [.sortedKeys])
    guard output.count <= 1_048_576 else { fail("Vision OCR output exceeds 1 MiB limit") }
    FileHandle.standardOutput.write(output)
}

@main
struct VisionOcrHelper {
    static func main() async {
        do {
            try await run()
        } catch {
            fail("VisionKit OCR failed: \(String(describing: error))")
        }
    }
}
