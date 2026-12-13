// OCR an image via Apple Vision. Usage: ocr <image> [--tsv]
import Foundation
import Vision
import AppKit

let args = CommandLine.arguments
guard args.count >= 2, let img = NSImage(contentsOfFile: args[1]),
      let tiff = img.tiffRepresentation, let rep = NSBitmapImageRep(data: tiff),
      let cg = rep.cgImage else {
    FileHandle.standardError.write("cannot load image\n".data(using: .utf8)!)
    exit(1)
}
let request = VNRecognizeTextRequest()
request.recognitionLevel = .accurate
request.usesLanguageCorrection = false
let handler = VNImageRequestHandler(cgImage: cg, options: [:])
try handler.perform([request])
let W = Double(cg.width), H = Double(cg.height)
for obs in (request.results ?? []) {
    guard let cand = obs.topCandidates(1).first else { continue }
    let b = obs.boundingBox // normalized, origin bottom-left
    let x = Int(b.minX * W), y = Int((1 - b.maxY) * H)
    let w = Int(b.width * W), h = Int(b.height * H)
    if args.contains("--tsv") {
        print("\(x)\t\(y)\t\(w)\t\(h)\t\(cand.string)")
    } else {
        print("[\(x),\(y) \(w)x\(h)] \(cand.string)")
    }
}
