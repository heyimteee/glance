// Does WindowServer's stored window shape (SLSCopyWindowShape + CGSPointInRegion) predict its own routing?
//   shapeprobe <wid> <pid> x1,y1 x2,y2 ...   (global top-left points)
// For each point: WS routing answer (SLSFindWindowAndOwner), and shape membership with global and window-local
// coordinates, so we can see which convention the region uses.
import AppKit
let sky = dlopen("/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight", RTLD_NOW)
typealias MainCID = @convention(c) () -> Int32
typealias CopyShape = @convention(c) (Int32, UInt32, UnsafeMutablePointer<Unmanaged<CFTypeRef>?>) -> Int32
typealias PointIn = @convention(c) (CFTypeRef, UnsafePointer<CGPoint>) -> Bool
typealias FindWin = @convention(c) (Int32, Int32, Int32, Int32, UnsafeMutablePointer<CGPoint>, UnsafeMutablePointer<CGPoint>, UnsafeMutablePointer<UInt32>, UnsafeMutablePointer<Int32>) -> Int32
typealias ConnPID = @convention(c) (Int32, UnsafeMutablePointer<pid_t>) -> Int32
func f<T>(_ n: String, _ t: T.Type) -> T { unsafeBitCast(dlsym(sky, n)!, to: t) }
let cid = f("SLSMainConnectionID", MainCID.self)()
let copyShape = f("SLSCopyWindowShape", CopyShape.self), pointIn = f("CGSPointInRegion", PointIn.self)
let find = f("SLSFindWindowAndOwner", FindWin.self), connPID = f("SLSConnectionGetPID", ConnPID.self)
let a = CommandLine.arguments
let wid = UInt32(a[1])!, pid = pid_t(a[2])!
var reg: Unmanaged<CFTypeRef>?
let err = copyShape(cid, wid, &reg)
guard err == 0, let region = reg?.takeRetainedValue() else { print("SHAPE copy failed err=\(err)"); exit(1) }
let info = (CGWindowListCopyWindowInfo([.optionIncludingWindow], wid) as! [[String: Any]]).first!
let b = info[kCGWindowBounds as String] as! [String: Double]
print("SHAPE wid=\(wid) bounds=\(b["X"]!),\(b["Y"]!) \(b["Width"]!)x\(b["Height"]!) region=\(CFCopyDescription(region)!)".prefix(400))
for arg in a.dropFirst(3) {
    let c = arg.split(separator: ",").compactMap { Double($0) }
    var p = CGPoint(x: c[0], y: c[1]); var wp = CGPoint.zero, w: UInt32 = 0, owner: Int32 = 0, op: pid_t = 0
    _ = find(cid, 0, 1, 0, &p, &wp, &w, &owner); _ = connPID(owner, &op)
    var g = CGPoint(x: c[0], y: c[1]); var l = CGPoint(x: c[0] - b["X"]!, y: c[1] - b["Y"]!)
    print("PT \(arg) ws=\(w == wid ? "THIS" : "other(\(w))") inGlobal=\(pointIn(region, &g)) inLocal=\(pointIn(region, &l))")
}
