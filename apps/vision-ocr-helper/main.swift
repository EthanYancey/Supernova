import CoreGraphics
import Foundation
import Vision

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(1)
}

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

do {
    let data = rgbaPath == "-"
        ? FileHandle.standardInput.readDataToEndOfFile()
        : try Data(contentsOf: URL(fileURLWithPath: rgbaPath))
    let expected = width * height * 4
    guard data.count == expected else {
        fail("RGBA byte length mismatch: expected \(expected), got \(data.count)")
    }
    guard let provider = CGDataProvider(data: data as CFData) else {
        fail("unable to create image data provider")
    }
    let bitmapInfo = CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue)
    guard let image = CGImage(
        width: width,
        height: height,
        bitsPerComponent: 8,
        bitsPerPixel: 32,
        bytesPerRow: width * 4,
        space: CGColorSpaceCreateDeviceRGB(),
        bitmapInfo: bitmapInfo,
        provider: provider,
        decode: nil,
        shouldInterpolate: false,
        intent: .defaultIntent
    ) else {
        fail("unable to construct CGImage from RGBA")
    }

    let request = VNRecognizeTextRequest()
    request.recognitionLevel = .accurate
    request.usesLanguageCorrection = true
    let handler = VNImageRequestHandler(cgImage: image, options: [:])
    var lastError: Error?
    for attempt in 1...3 {
        do {
            try handler.perform([request])
            lastError = nil
            break
        } catch {
            lastError = error
            if attempt < 3 { Thread.sleep(forTimeInterval: Double(attempt)) }
        }
    }
    if let lastError { throw lastError }

    var results: [[String: Any]] = []
    for observation in request.results ?? [] {
        guard let candidate = observation.topCandidates(1).first else { continue }
        let text = candidate.string.trimmingCharacters(in: .whitespacesAndNewlines)
        if text.isEmpty { continue }
        let box = observation.boundingBox
        let confidence = max(0.0, min(1.0, Double(candidate.confidence)))
        results.append([
            "text": text,
            "confidence": confidence,
            "x": Double(box.origin.x),
            "y": Double(1.0 - box.origin.y - box.height),
            "width": Double(box.width),
            "height": Double(box.height),
        ])
        if results.count == 128 { break }
    }
    let output = try JSONSerialization.data(withJSONObject: results, options: [.sortedKeys])
    guard output.count <= 1_048_576 else { fail("Vision OCR output exceeds 1 MiB limit") }
    FileHandle.standardOutput.write(output)
} catch {
    fail("Vision OCR failed: \(String(describing: error))")
}
