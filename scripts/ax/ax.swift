// Text-only accessibility inspector for the Mirume Debug app.
// usage: ax dump [maxDepth] [pathFilter]   — prints the AX tree of the app's windows + menubar
//        ax press <path>                    — AXPress the element at a dotted index path
//        ax set <path> <attr> <value>       — set a bool/string attribute
//        ax menu <Top>/<Item>[/<Sub>]       — press a menu item by titles
import ApplicationServices
import AppKit
import Foundation

let bundleID = "wtf.laux.Mirume.debug"
guard let app = NSRunningApplication.runningApplications(withBundleIdentifier: bundleID).first else {
    print("not running"); exit(1)
}
let root = AXUIElementCreateApplication(app.processIdentifier)
AXUIElementSetMessagingTimeout(root, 3)

func attr(_ e: AXUIElement, _ name: String) -> AnyObject? {
    var v: AnyObject?
    return AXUIElementCopyAttributeValue(e, name as CFString, &v) == .success ? v : nil
}
func str(_ e: AXUIElement, _ name: String) -> String? {
    guard let v = attr(e, name) else { return nil }
    if let s = v as? String { return s.isEmpty ? nil : s }
    if let n = v as? NSNumber { return n.stringValue }
    if CFGetTypeID(v) == AXValueGetTypeID() {
        let av = v as! AXValue
        var p = CGPoint.zero, s = CGSize.zero
        if AXValueGetValue(av, .cgPoint, &p) { return "\(Int(p.x)),\(Int(p.y))" }
        if AXValueGetValue(av, .cgSize, &s) { return "\(Int(s.width))x\(Int(s.height))" }
    }
    return nil
}
func children(_ e: AXUIElement) -> [AXUIElement] { (attr(e, kAXChildrenAttribute) as? [AXUIElement]) ?? [] }
func actions(_ e: AXUIElement) -> [String] {
    var a: CFArray?
    AXUIElementCopyActionNames(e, &a)
    return ((a as? [String]) ?? []).filter { !["AXShowMenu","AXScrollToVisible"].contains($0) && !$0.hasPrefix("Name:") }
}
func line(_ e: AXUIElement) -> String {
    var parts: [String] = []
    let role = str(e, kAXRoleAttribute) ?? "?"
    var r = role.replacingOccurrences(of: "AX", with: "")
    if let sr = str(e, kAXSubroleAttribute) { r += "/" + sr.replacingOccurrences(of: "AX", with: "") }
    parts.append(r)
    for (k, label) in [(kAXTitleAttribute, "t"), (kAXDescriptionAttribute, "d"), (kAXValueAttribute, "v"), (kAXHelpAttribute, "h"), (kAXIdentifierAttribute, "id"), ("AXMenuItemCmdChar", "key")] {
        if var s = str(e, k) { if s.count > 80 { s = String(s.prefix(80)) + "…" }; parts.append("\(label)=\"\(s)\"") }
    }
    if let en = attr(e, kAXEnabledAttribute) as? Bool, !en { parts.append("DISABLED") }
    if let sel = attr(e, kAXSelectedAttribute) as? Bool, sel { parts.append("SELECTED") }
    if let f = attr(e, kAXFocusedAttribute) as? Bool, f { parts.append("FOCUSED") }
    if let p = str(e, kAXPositionAttribute), let s = str(e, kAXSizeAttribute) { parts.append("@\(p) \(s)") }
    let a = actions(e); if !a.isEmpty { parts.append("[" + a.map { $0.replacingOccurrences(of: "AX", with: "") }.joined(separator: ",") + "]") }
    return parts.joined(separator: " ")
}
func dump(_ e: AXUIElement, _ path: String, _ depth: Int, _ max: Int) {
    print(String(repeating: "  ", count: depth) + path + " " + line(e))
    guard depth < max else { return }
    let kids = children(e)
    if kids.count > 400 { 
        for (i, k) in kids.prefix(12).enumerated() { dump(k, path + "." + String(i), depth + 1, max) }
        print(String(repeating: "  ", count: depth + 1) + "… \(kids.count - 12) more children")
        return
    }
    for (i, k) in kids.enumerated() { dump(k, path + "." + String(i), depth + 1, max) }
}
func resolve(_ path: String) -> AXUIElement? {
    var e = root
    for comp in path.split(separator: ".").dropFirst() {
        let kids = children(e); guard let i = Int(comp), i < kids.count else { return nil }
        e = kids[i]
    }
    return e
}
let args = CommandLine.arguments
switch args.count > 1 ? args[1] : "dump" {
case "dump":
    let max = args.count > 2 ? Int(args[2]) ?? 40 : 40
    let start = args.count > 3 ? args[3] : "r"
    guard let e = resolve(start) else { print("no such path"); exit(1) }
    dump(e, start, 0, max)
case "press":
    guard let e = resolve(args[2]) else { print("no such path"); exit(1) }
    let act = args.count > 3 ? args[3] : kAXPressAction
    print(line(e)); print("->", AXUIElementPerformAction(e, act as CFString).rawValue)
case "set":
    guard let e = resolve(args[2]) else { print("no such path"); exit(1) }
    let v: CFTypeRef = args[4] == "true" ? (kCFBooleanTrue as CFTypeRef) : args[4] == "false" ? (kCFBooleanFalse as CFTypeRef) : (args[4] as CFString as CFTypeRef)
    print(line(e)); print("->", AXUIElementSetAttributeValue(e, args[3] as CFString, v).rawValue)
case "menu":
    let titles = args[2].split(separator: "/").map(String.init)
    guard let bar = attr(root, kAXMenuBarAttribute) else { print("no menubar"); exit(1) }
    var cur = bar as! AXUIElement
    for (n, t) in titles.enumerated() {
        var items = children(cur)
        if n > 0, items.count == 1, str(items[0], kAXRoleAttribute) == "AXMenu" { items = children(items[0]) }
        guard let hit = items.first(where: { (str($0, kAXTitleAttribute) ?? "").hasPrefix(t) }) else { print("no item \(t); have:", items.compactMap { str($0, kAXTitleAttribute) }); exit(1) }
        cur = hit
    }
    print(line(cur)); print("->", AXUIElementPerformAction(cur, kAXPressAction as CFString).rawValue)
case "size":
    guard let e = resolve(args[2]) else { exit(1) }
    var sz = CGSize(width: Double(args[3])!, height: Double(args[4])!)
    let v = AXValueCreate(.cgSize, &sz)!
    print("->", AXUIElementSetAttributeValue(e, kAXSizeAttribute as CFString, v).rawValue)
default: print("?")
}
