// List on-screen windows: id, owner, name, bounds (points).
import CoreGraphics
import Foundation

let opts = CGWindowListOption(arrayLiteral: .optionOnScreenOnly, .excludeDesktopElements)
guard let list = CGWindowListCopyWindowInfo(opts, kCGNullWindowID) as? [[String: Any]] else {
    print("[]"); exit(1)
}
var out: [[String: Any]] = []
for w in list {
    guard let bounds = w[kCGWindowBounds as String] as? [String: Any] else { continue }
    out.append([
        "id": w[kCGWindowNumber as String] ?? 0,
        "owner": w[kCGWindowOwnerName as String] ?? "",
        "name": w[kCGWindowName as String] ?? "",
        "layer": w[kCGWindowLayer as String] ?? -1,
        "x": bounds["X"] ?? 0, "y": bounds["Y"] ?? 0,
        "w": bounds["Width"] ?? 0, "h": bounds["Height"] ?? 0,
    ])
}
let data = try JSONSerialization.data(withJSONObject: out, options: [.sortedKeys])
print(String(data: data, encoding: .utf8)!)
