// Post a pixel scroll event at the current mouse position. Usage: scroll <dy> [dx]
import CoreGraphics
import Foundation

let dy = Int32(CommandLine.arguments.count > 1 ? Int(CommandLine.arguments[1]) ?? 0 : 0)
let dx = Int32(CommandLine.arguments.count > 2 ? Int(CommandLine.arguments[2]) ?? 0 : 0)
if let ev = CGEvent(scrollWheelEvent2Source: nil, units: .line, wheelCount: 2, wheel1: dy, wheel2: dx, wheel3: 0) {
    ev.post(tap: .cghidEventTap)
}
