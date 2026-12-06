import Foundation
import AppKit
import ApplicationServices
import CoreGraphics

// MARK: - 日志与标准输出工具

/// 将日志写入标准错误输出，避免污染 stdout 的 NDJSON 协议流
func logStderr(_ message: String) {
    if let data = "[macos-cua-bridge] \(message)\n".data(using: .utf8) {
        FileHandle.standardError.write(data)
    }
}

/// 串行队列保护 stdout 写入，防止多处响应交错
let stdoutQueue = DispatchQueue(label: "com.antigravity.cua.stdout")

func writeJSONLine(_ object: [String: Any]) {
    stdoutQueue.sync {
        do {
            let data = try JSONSerialization.data(withJSONObject: object, options: [])
            FileHandle.standardOutput.write(data)
            FileHandle.standardOutput.write(Data([0x0A]))
        } catch {
            logStderr("JSON 序列化失败: \(error.localizedDescription)")
        }
    }
}

func sendSuccess(id: Any?, result: Any) {
    var payload: [String: Any] = [
        "ok": true,
        "result": result
    ]
    payload["id"] = id ?? NSNull()
    writeJSONLine(payload)
}

func sendError(id: Any?, code: String, message: String) {
    var payload: [String: Any] = [
        "ok": false,
        "error": [
            "code": code,
            "message": message
        ]
    ]
    payload["id"] = id ?? NSNull()
    writeJSONLine(payload)
}

// MARK: - 桥接错误类型

struct BridgeError: Error {
    let code: String
    let message: String
}

// MARK: - 内存数据结构

struct CachedAXElement {
    let element: AXUIElement
    let frame: CGRect?
}

struct DiscoveredApp {
    let id: String
    let displayName: String
    let path: String
    let bundleId: String?
}

struct WindowInfoItem {
    let id: CGWindowID
    let pid: pid_t
    let title: String
    let bounds: CGRect
    let layer: Int
}

// MARK: - 键码与修饰键映射

struct KeyResolution {
    let keyCode: CGKeyCode?
    let flags: CGEventFlags
}

// MARK: - 原生控制引擎核心

final class MacOSCuaBridge {
    /// 按规范化应用标识缓存最近一次 get_app_state 采集的元素索引映射
    private var axCache: [String: [Int: CachedAXElement]] = [:]
    /// 请求参数名到规范化缓存键的别名映射（例如 displayName -> bundleId）
    private var appKeyAliases: [String: String] = [:]

    // MARK: 请求分发

    func handleRequest(_ req: [String: Any]) {
        let reqId = req["id"]
        guard let method = req["method"] as? String else {
            sendError(id: reqId, code: "INVALID_PARAMS", message: "请求缺少有效的字符串字段 method")
            return
        }
        let params = req["params"] as? [String: Any] ?? [:]

        do {
            let result = try dispatch(method: method, params: params)
            sendSuccess(id: reqId, result: result)
        } catch let err as BridgeError {
            sendError(id: reqId, code: err.code, message: err.message)
        } catch {
            sendError(id: reqId, code: "INTERNAL_ERROR", message: error.localizedDescription)
        }
    }

    private func dispatch(method: String, params: [String: Any]) throws -> Any {
        switch method {
        case "ping":
            return handlePing()
        case "check_permissions":
            return handleCheckPermissions()
        case "list_apps":
            return handleListApps()
        case "list_windows":
            return handleListWindows()
        case "get_app_state":
            return try handleGetAppState(params)
        case "capture_desktop":
            return try handleCaptureDesktop(params)
        case "click":
            return try handleClick(params)
        case "drag":
            return try handleDrag(params)
        case "scroll":
            return try handleScroll(params)
        case "set_value":
            return try handleSetValue(params)
        case "type_text":
            return try handleTypeText(params)
        case "paste":
            return try handlePaste(params)
        case "press_key":
            return try handlePressKey(params)
        case "select_text":
            return try handleSelectText(params)
        case "perform_secondary_action":
            return try handlePerformSecondaryAction(params)
        case "reset":
            return handleReset()
        default:
            throw BridgeError(code: "METHOD_NOT_FOUND", message: "未知方法: \(method)")
        }
    }

    // MARK: 1. ping

    private func handlePing() -> [String: Any] {
        return [
            "pong": true,
            "pid": Int(ProcessInfo.processInfo.processIdentifier),
            "platform": "mac",
            "macosVersion": ProcessInfo.processInfo.operatingSystemVersionString
        ]
    }

    // MARK: 2. check_permissions

    private func isAccessibilityGranted() -> Bool {
        // 严格禁止弹出系统授权提示窗口，仅静默查询状态
        let promptKey = kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String
        let options = [promptKey: false] as CFDictionary
        return AXIsProcessTrustedWithOptions(options)
    }

    private func handleCheckPermissions() -> [String: Any] {
        return [
            "accessibility": isAccessibilityGranted(),
            "screenRecording": CGPreflightScreenCaptureAccess(),
            "platform": "mac"
        ]
    }

    // MARK: 3. list_apps

    private func collectWindowInfos() -> [WindowInfoItem] {
        let options: CGWindowListOption = [.optionOnScreenOnly, .excludeDesktopElements]
        guard let rawList = CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[String: Any]] else {
            return []
        }

        var items: [WindowInfoItem] = []
        for entry in rawList {
            guard let pidNum = entry[kCGWindowOwnerPID as String] as? NSNumber,
                  let winNum = entry[kCGWindowNumber as String] as? NSNumber,
                  let boundsDict = entry[kCGWindowBounds as String] as? NSDictionary,
                  let bounds = CGRect(dictionaryRepresentation: boundsDict) else {
                continue
            }
            // 过滤掉无面积的幽灵窗口
            if bounds.width < 2 || bounds.height < 2 {
                continue
            }
            let layer = (entry[kCGWindowLayer as String] as? NSNumber)?.intValue ?? 0
            let title = (entry[kCGWindowName as String] as? String) ?? ""
            items.append(WindowInfoItem(
                id: CGWindowID(winNum.uint32Value),
                pid: pid_t(pidNum.int32Value),
                title: title,
                bounds: bounds,
                layer: layer
            ))
        }
        return items
    }

    private func scanInstalledApps() -> [DiscoveredApp] {
        let fm = FileManager.default
        let homeApps = NSHomeDirectory() + "/Applications"
        let roots = ["/Applications", "/System/Applications", homeApps]

        var results: [DiscoveredApp] = []
        var seenPaths = Set<String>()

        func scanDir(_ dirPath: String, depth: Int) {
            guard depth <= 2 else { return }
            guard let contents = try? fm.contentsOfDirectory(atPath: dirPath) else { return }
            for name in contents {
                let fullPath = (dirPath as NSString).appendingPathComponent(name)
                if name.hasSuffix(".app") {
                    let stdPath = (fullPath as NSString).standardizingPath
                    if seenPaths.contains(stdPath) { continue }
                    seenPaths.insert(stdPath)

                    let bundle = Bundle(path: stdPath)
                    let bundleId = bundle?.bundleIdentifier
                    let displayName = (bundle?.object(forInfoDictionaryKey: "CFBundleDisplayName") as? String)
                        ?? (bundle?.object(forInfoDictionaryKey: "CFBundleName") as? String)
                        ?? String(name.dropLast(4))
                    let canonicalId = bundleId ?? displayName
                    results.append(DiscoveredApp(
                        id: canonicalId,
                        displayName: displayName,
                        path: stdPath,
                        bundleId: bundleId
                    ))
                } else if depth < 2 {
                    var isDir: ObjCBool = false
                    if fm.fileExists(atPath: fullPath, isDirectory: &isDir), isDir.boolValue {
                        scanDir(fullPath, depth: depth + 1)
                    }
                }
            }
        }

        for root in roots {
            scanDir(root, depth: 1)
        }
        return results
    }

    private func handleListApps() -> [[String: Any]] {
        let windowInfos = collectWindowInfos()
        var windowsByPid: [pid_t: [WindowInfoItem]] = [:]
        for w in windowInfos {
            windowsByPid[w.pid, default: []].append(w)
        }

        let runningApps = NSWorkspace.shared.runningApplications.filter { $0.activationPolicy == .regular }
        let installedApps = scanInstalledApps()

        var entries: [[String: Any]] = []
        var coveredBundleIds = Set<String>()
        var coveredPaths = Set<String>()
        var coveredNames = Set<String>()

        for app in runningApps {
            let pid = app.processIdentifier
            let displayName = app.localizedName ?? app.bundleURL?.deletingPathExtension().lastPathComponent ?? "PID-\(pid)"
            let bundleId = app.bundleIdentifier
            let id = bundleId ?? displayName
            let path = app.bundleURL?.path ?? ""

            if let bid = bundleId { coveredBundleIds.insert(bid.lowercased()) }
            if !path.isEmpty { coveredPaths.insert((path as NSString).standardizingPath) }
            coveredNames.insert(displayName.lowercased())

            let appWindows = (windowsByPid[pid] ?? [])
                .filter { $0.layer == 0 }
                .map { w -> [String: Any] in
                    return [
                        "id": Int(w.id),
                        "title": w.title,
                        "bounds": [
                            "x": w.bounds.origin.x,
                            "y": w.bounds.origin.y,
                            "width": w.bounds.size.width,
                            "height": w.bounds.size.height
                        ]
                    ]
                }

            var item: [String: Any] = [
                "id": id,
                "displayName": displayName,
                "path": path,
                "pid": Int(pid),
                "isRunning": true,
                "windows": appWindows
            ]
            if appWindows.isEmpty, let fallback = windowsByPid[pid], !fallback.isEmpty {
                item["windows"] = fallback.map { w -> [String: Any] in
                    return [
                        "id": Int(w.id),
                        "title": w.title,
                        "bounds": [
                            "x": w.bounds.origin.x,
                            "y": w.bounds.origin.y,
                            "width": w.bounds.size.width,
                            "height": w.bounds.size.height
                        ]
                    ]
                }
            }
            entries.append(item)
        }

        for installed in installedApps {
            let stdPath = (installed.path as NSString).standardizingPath
            if let bid = installed.bundleId, coveredBundleIds.contains(bid.lowercased()) {
                continue
            }
            if coveredPaths.contains(stdPath) || coveredNames.contains(installed.displayName.lowercased()) {
                continue
            }
            entries.append([
                "id": installed.id,
                "displayName": installed.displayName,
                "path": stdPath,
                "isRunning": false,
                "windows": []
            ])
        }

        return entries
    }

    // MARK: 应用解析与启动辅助

    private func normalizeAppQuery(_ raw: String) -> String {
        var s = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if s.hasSuffix("/") {
            s = String(s.dropLast())
        }
        return s
    }

    private func stripDotApp(_ name: String) -> String {
        if name.lowercased().hasSuffix(".app") {
            return String(name.dropLast(4))
        }
        return name
    }

    private func findRunningApp(matching query: String) -> NSRunningApplication? {
        let q = normalizeAppQuery(query)
        let qLower = q.lowercased()
        let qNoAppLower = stripDotApp(q).lowercased()

        let running = NSWorkspace.shared.runningApplications.filter { $0.activationPolicy == .regular }

        // 1. 精确匹配 bundleIdentifier
        if let match = running.first(where: { ($0.bundleIdentifier ?? "").lowercased() == qLower }) {
            return match
        }
        // 2. 匹配 .app 路径
        if let match = running.first(where: {
            guard let p = $0.bundleURL?.path else { return false }
            return (p as NSString).standardizingPath == (q as NSString).standardizingPath
        }) {
            return match
        }
        // 3. 匹配应用展示名 / 文件名（忽略大小写及 .app 后缀）
        if let match = running.first(where: {
            let loc = ($0.localizedName ?? "").lowercased()
            let fileBase = ($0.bundleURL?.deletingPathExtension().lastPathComponent ?? "").lowercased()
            return loc == qNoAppLower || fileBase == qNoAppLower
        }) {
            return match
        }
        return nil
    }

    private func findInstalledApp(matching query: String) -> DiscoveredApp? {
        let q = normalizeAppQuery(query)
        let qLower = q.lowercased()
        let qNoAppLower = stripDotApp(q).lowercased()

        // 若传入直接是磁盘上的 .app 路径
        if qLower.hasSuffix(".app"), FileManager.default.fileExists(atPath: q) {
            let stdPath = (q as NSString).standardizingPath
            let bundle = Bundle(path: stdPath)
            let bundleId = bundle?.bundleIdentifier
            let displayName = (bundle?.object(forInfoDictionaryKey: "CFBundleDisplayName") as? String)
                ?? (bundle?.object(forInfoDictionaryKey: "CFBundleName") as? String)
                ?? stripDotApp((stdPath as NSString).lastPathComponent)
            return DiscoveredApp(id: bundleId ?? displayName, displayName: displayName, path: stdPath, bundleId: bundleId)
        }

        let installed = scanInstalledApps()
        if let match = installed.first(where: { ($0.bundleId ?? "").lowercased() == qLower }) {
            return match
        }
        if let match = installed.first(where: { ($0.path as NSString).standardizingPath == (q as NSString).standardizingPath }) {
            return match
        }
        if let match = installed.first(where: {
            let nameMatch = $0.displayName.lowercased() == qNoAppLower
            let fileMatch = stripDotApp(($0.path as NSString).lastPathComponent).lowercased() == qNoAppLower
            return nameMatch || fileMatch
        }) {
            return match
        }
        return nil
    }

    private func resolveRunningApp(query: String, launchIfNeeded: Bool) throws -> (app: NSRunningApplication, resolvedId: String, displayName: String) {
        if let running = findRunningApp(matching: query) {
            let displayName = running.localizedName ?? running.bundleURL?.deletingPathExtension().lastPathComponent ?? query
            let resolvedId = running.bundleIdentifier ?? displayName
            return (running, resolvedId, displayName)
        }

        guard launchIfNeeded else {
            throw BridgeError(code: "APP_NOT_FOUND", message: "未找到正在运行的应用: \(query)")
        }

        guard let installed = findInstalledApp(matching: query) else {
            throw BridgeError(code: "APP_NOT_FOUND", message: "未在运行中或应用目录中找到应用: \(query)")
        }

        // 启动未运行的应用并轮询等待实例与窗口出现（最多 3 秒）
        let appURL = URL(fileURLWithPath: installed.path)
        let config = NSWorkspace.OpenConfiguration()
        config.activates = true

        let sem = DispatchSemaphore(value: 0)
        var launchErr: Error?
        var launchedApp: NSRunningApplication?

        NSWorkspace.shared.openApplication(at: appURL, configuration: config) { runningApp, error in
            launchedApp = runningApp
            launchErr = error
            sem.signal()
        }

        _ = sem.wait(timeout: .now() + 3.0)
        if let err = launchErr {
            throw BridgeError(code: "APP_LAUNCH_FAILED", message: "启动应用 \(installed.displayName) 失败: \(err.localizedDescription)")
        }

        let deadline = Date().addingTimeInterval(3.0)
        var currentApp = launchedApp ?? findRunningApp(matching: installed.id) ?? findRunningApp(matching: query)

        while Date() < deadline {
            if let app = currentApp {
                let pid = app.processIdentifier
                let hasWindow = collectWindowInfos().contains { $0.pid == pid && $0.layer == 0 }
                if hasWindow && app.isFinishedLaunching {
                    let displayName = app.localizedName ?? installed.displayName
                    let resolvedId = app.bundleIdentifier ?? installed.id
                    return (app, resolvedId, displayName)
                }
            } else {
                currentApp = findRunningApp(matching: installed.id) ?? findRunningApp(matching: query)
            }
            usleep(100_000)
        }

        if let app = currentApp ?? findRunningApp(matching: installed.id) ?? findRunningApp(matching: query) {
            let displayName = app.localizedName ?? installed.displayName
            let resolvedId = app.bundleIdentifier ?? installed.id
            return (app, resolvedId, displayName)
        }

        throw BridgeError(code: "APP_LAUNCH_FAILED", message: "应用 \(installed.displayName) 启动超时（3 秒内未检测到运行实例）")
    }

    private func resolveCacheKey(for query: String) -> String {
        let normalized = normalizeAppQuery(query).lowercased()
        if let mapped = appKeyAliases[normalized] {
            return mapped
        }
        if let running = findRunningApp(matching: query) {
            let canonical = (running.bundleIdentifier ?? running.localizedName ?? query).lowercased()
            if axCache[canonical] != nil {
                return canonical
            }
        }
        return normalized
    }

    private func getCachedElement(appQuery: String, elementIndex: Int) throws -> (cacheKey: String, cached: CachedAXElement) {
        let key = resolveCacheKey(for: appQuery)
        guard let appMap = axCache[key] else {
            throw BridgeError(code: "ELEMENT_NOT_FOUND", message: "未找到应用 \"\(appQuery)\" 的元素缓存，请先调用 get_app_state")
        }
        guard let item = appMap[elementIndex] else {
            throw BridgeError(code: "ELEMENT_NOT_FOUND", message: "应用 \"\(appQuery)\" 中不存在索引 [\(elementIndex)] 的元素，请重新获取最新界面状态")
        }
        return (key, item)
    }

    private func activateApp(_ app: NSRunningApplication) {
        if !app.isActive {
            app.activate(options: [])
            usleep(60_000)
        }
    }

    private func handleListWindows() -> [[String: Any]] {
        let windowInfos = collectWindowInfos()
        var appByPid: [pid_t: NSRunningApplication] = [:]
        for app in NSWorkspace.shared.runningApplications where app.activationPolicy == .regular {
            appByPid[app.processIdentifier] = app
        }

        var results: [[String: Any]] = []
        for w in windowInfos where w.layer == 0 {
            guard let app = appByPid[w.pid] else { continue }
            let displayName = app.localizedName
                ?? app.bundleURL?.deletingPathExtension().lastPathComponent
                ?? "PID-\(w.pid)"
            let appId = app.bundleIdentifier ?? displayName
            results.append([
                "id": Int(w.id),
                "app": appId,
                "displayName": displayName,
                "pid": Int(w.pid),
                "title": w.title,
                "bounds": [
                    "x": w.bounds.origin.x,
                    "y": w.bounds.origin.y,
                    "width": w.bounds.size.width,
                    "height": w.bounds.size.height
                ]
            ])
        }
        return results
    }

    private func resolveWindowIdParam(_ value: Any?) -> CGWindowID? {
        if let n = value as? NSNumber {
            return CGWindowID(n.uint32Value)
        }
        if let s = value as? String, let parsed = UInt32(s.trimmingCharacters(in: .whitespacesAndNewlines)) {
            return CGWindowID(parsed)
        }
        return nil
    }

    private func resolveAppQueryFromParams(_ params: [String: Any]) throws -> (query: String, targetWindowId: CGWindowID?) {
        let targetWindowId = resolveWindowIdParam(params["window_id"] ?? params["windowId"])
        if let appQuery = params["app"] as? String, !appQuery.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return (appQuery, targetWindowId)
        }
        if let winId = targetWindowId {
            if let win = collectWindowInfos().first(where: { $0.id == winId }),
               let running = NSRunningApplication(processIdentifier: win.pid) {
                let query = running.bundleIdentifier
                    ?? running.localizedName
                    ?? running.bundleURL?.deletingPathExtension().lastPathComponent
                    ?? ""
                if !query.isEmpty {
                    return (query, winId)
                }
            }
            throw BridgeError(code: "WINDOW_NOT_FOUND", message: "未找到 window_id=\(winId) 对应的运行中应用窗口")
        }
        throw BridgeError(code: "INVALID_PARAMS", message: "get_app_state 缺少必填参数 app 或 window_id")
    }

    // MARK: 4. get_app_state

    private func handleGetAppState(_ params: [String: Any]) throws -> [String: Any] {
        let (appQuery, targetWindowId) = try resolveAppQueryFromParams(params)

        let includeScreenshot = (params["includeScreenshot"] as? Bool) ?? false
        let launchIfNeeded = (params["launchIfNeeded"] as? Bool) ?? true
        let defaultScreenshotDir = (NSTemporaryDirectory() as NSString).appendingPathComponent("computer-use-screenshots")
        let screenshotDir = (params["screenshotDir"] as? String) ?? defaultScreenshotDir
        let maxDepth = (params["maxDepth"] as? Int) ?? 18
        let maxElements = (params["maxElements"] as? Int) ?? 600

        let resolved = try resolveRunningApp(query: appQuery, launchIfNeeded: launchIfNeeded)

        guard isAccessibilityGranted() else {
            throw BridgeError(
                code: "PERMISSION_DENIED_ACCESSIBILITY",
                message: "未授予辅助功能权限。请前往「系统设置 -> 隐私与安全性 -> 辅助功能」，开启当前终端或宿主应用（如 Antigravity / Terminal / node）的权限开关后重试。"
            )
        }

        let pid = resolved.app.processIdentifier
        let axApp = AXUIElementCreateApplication(pid)

        var newCache: [Int: CachedAXElement] = [:]
        var nextIndex = 1
        var lines: [String] = []
        var visitedNodes = 0
        let maxVisitedNodes = max(maxElements * 8, 5000)

        let windows = copyAXElements(axApp, attribute: kAXWindowsAttribute as CFString)
        let roots: [AXUIElement]
        if !windows.isEmpty {
            roots = windows
        } else if let focusedWin = copyAXElement(axApp, attribute: kAXFocusedWindowAttribute as CFString) {
            roots = [focusedWin]
        } else if let mainWin = copyAXElement(axApp, attribute: kAXMainWindowAttribute as CFString) {
            roots = [mainWin]
        } else {
            roots = []
        }

        func traverse(_ element: AXUIElement, depth: Int) {
            if depth > maxDepth || nextIndex > maxElements || visitedNodes >= maxVisitedNodes {
                return
            }
            visitedNodes += 1

            let role = copyAXString(element, attribute: kAXRoleAttribute as CFString) ?? "AXUnknown"
            let subrole = copyAXString(element, attribute: kAXSubroleAttribute as CFString)
            let title = copyAXString(element, attribute: kAXTitleAttribute as CFString)
            let valueStr = copyAXValueAsString(element)
            let desc = copyAXString(element, attribute: kAXDescriptionAttribute as CFString)
            let placeholder = copyAXString(element, attribute: kAXPlaceholderValueAttribute as CFString)
            let enabled = copyAXBool(element, attribute: kAXEnabledAttribute as CFString)
            let focused = copyAXBool(element, attribute: kAXFocusedAttribute as CFString)
            let selected = copyAXBool(element, attribute: kAXSelectedAttribute as CFString)
            let frame = copyAXFrame(element)
            let actions = copyAXActionNames(element)

            let hasText = !(title ?? "").isEmpty
                || !(valueStr ?? "").isEmpty
                || !(desc ?? "").isEmpty
                || !(placeholder ?? "").isEmpty

            let interactiveRoles: Set<String> = [
                "AXButton", "AXTextField", "AXTextArea", "AXSearchField", "AXSecureTextField",
                "AXCheckBox", "AXRadioButton", "AXPopUpButton", "AXComboBox", "AXSlider",
                "AXLink", "AXMenuItem", "AXMenuBarItem", "AXTab", "AXRow", "AXCell",
                "AXIncrementor", "AXDisclosureTriangle", "AXColorWell", "AXSegmentedControl",
                "AXSwitch", "AXToolbar"
            ]
            let interactiveActions: Set<String> = [
                "AXPress", "AXConfirm", "AXPick", "AXIncrement", "AXDecrement",
                "AXShowMenu", "AXDisclose", "AXCancel"
            ]

            let isInteractive = interactiveRoles.contains(role) || actions.contains(where: { interactiveActions.contains($0) })
            let shouldIndex = (isInteractive || hasText) && nextIndex <= maxElements

            var assignedIdx: Int? = nil
            if shouldIndex {
                assignedIdx = nextIndex
                newCache[nextIndex] = CachedAXElement(element: element, frame: frame)
                nextIndex += 1
            }

            let lineIndex = lines.count
            let indent = String(repeating: "  ", count: depth)
            var parts: [String] = []
            if let idx = assignedIdx {
                parts.append("[\(idx)]")
            }
            if let sr = subrole, !sr.isEmpty {
                parts.append("\(role)(\(sr))")
            } else {
                parts.append(role)
            }

            if let t = title, !t.isEmpty {
                parts.append("\"\(escapeQuoted(truncateText(t, limit: 160)))\"")
            }
            if let v = valueStr, !v.isEmpty, v != title {
                parts.append("value=\"\(escapeQuoted(truncateText(v, limit: 200)))\"")
            }
            if let d = desc, !d.isEmpty, d != title {
                parts.append("desc=\"\(escapeQuoted(truncateText(d, limit: 120)))\"")
            }
            if let p = placeholder, !p.isEmpty {
                parts.append("placeholder=\"\(escapeQuoted(truncateText(p, limit: 80)))\"")
            }
            if let f = frame {
                parts.append("(pos=\(Int(round(f.origin.x))),\(Int(round(f.origin.y))) size=\(Int(round(f.size.width)))x\(Int(round(f.size.height))))")
            }
            if enabled == false {
                parts.append("disabled")
            }
            if focused == true {
                parts.append("focused")
            }
            if selected == true {
                parts.append("selected")
            }
            if !actions.isEmpty {
                parts.append("actions=[\(actions.joined(separator: ","))]")
            }

            // 先占位插入，如果该容器未分配索引且没有任何有效子输出，则剪枝避免冗余空行
            lines.append(indent + parts.joined(separator: " "))
            let beforeChildrenCount = lines.count

            let children = copyAXElements(element, attribute: kAXChildrenAttribute as CFString)
            for child in children {
                if nextIndex > maxElements || visitedNodes >= maxVisitedNodes {
                    break
                }
                traverse(child, depth: depth + 1)
            }

            let addedChildren = lines.count - beforeChildrenCount
            if assignedIdx == nil && addedChildren == 0 && role != "AXWindow" {
                lines.remove(at: lineIndex)
            }
        }

        for root in roots {
            traverse(root, depth: 0)
        }

        // 更新缓存与别名索引
        let cacheKey = resolved.resolvedId.lowercased()
        axCache[cacheKey] = newCache
        appKeyAliases[normalizeAppQuery(appQuery).lowercased()] = cacheKey
        appKeyAliases[resolved.displayName.lowercased()] = cacheKey
        appKeyAliases[cacheKey] = cacheKey

        let elementCount = nextIndex - 1
        let textOutput: String
        if lines.isEmpty {
            textOutput = "(应用 \(resolved.displayName) 当前未暴露可见窗口或辅助功能节点)"
        } else {
            textOutput = lines.joined(separator: "\n")
        }

        var response: [String: Any] = [
            "app": resolved.resolvedId,
            "displayName": resolved.displayName,
            "pid": Int(pid),
            "text": textOutput,
            "elementCount": elementCount
        ]

        if includeScreenshot {
            if CGPreflightScreenCaptureAccess() {
                do {
                    let shot = try captureAppScreenshot(pid: pid, targetWindowId: targetWindowId, screenshotDir: screenshotDir)
                    response["screenshot"] = shot
                } catch let err as BridgeError {
                    response["screenshot"] = NSNull()
                    response["screenshotError"] = "\(err.code): \(err.message)"
                } catch {
                    response["screenshot"] = NSNull()
                    response["screenshotError"] = error.localizedDescription
                }
            } else {
                response["screenshot"] = NSNull()
                response["screenshotError"] = "PERMISSION_DENIED_SCREEN_RECORDING"
            }
        } else {
            response["screenshot"] = NSNull()
        }

        return response
    }

    private func runScreencapture(args: [String], filepath: String) throws -> [String: Any] {
        let fm = FileManager.default
        // 使用系统 /usr/sbin/screencapture 工具，绝不调用已废弃的 CGWindowListCreateImage
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
        proc.arguments = args
        let errPipe = Pipe()
        proc.standardError = errPipe

        do {
            try proc.run()
            proc.waitUntilExit()
        } catch {
            throw BridgeError(code: "SCREENSHOT_FAILED", message: "调用 screencapture 失败: \(error.localizedDescription)")
        }

        if proc.terminationStatus != 0 || !fm.fileExists(atPath: filepath) {
            let errData = errPipe.fileHandleForReading.readDataToEndOfFile()
            let errStr = String(data: errData, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            throw BridgeError(code: "SCREENSHOT_FAILED", message: "screencapture 退出码 \(proc.terminationStatus) \(errStr)")
        }

        var result: [String: Any] = [
            "path": filepath,
            "url": URL(fileURLWithPath: filepath).absoluteString
        ]

        if let dims = readPNGDimensions(atPath: filepath) {
            result["width"] = dims.width
            result["height"] = dims.height
        }
        return result
    }

    private func captureAppScreenshot(pid: pid_t, targetWindowId: CGWindowID?, screenshotDir: String) throws -> [String: Any] {
        let fm = FileManager.default
        try fm.createDirectory(atPath: screenshotDir, withIntermediateDirectories: true, attributes: nil)

        let windows = collectWindowInfos().filter { $0.pid == pid }
        let targetWindow = (targetWindowId.flatMap { wid in windows.first(where: { $0.id == wid }) })
            ?? windows.first(where: { $0.layer == 0 })
            ?? windows.first

        let timestamp = Int(Date().timeIntervalSince1970 * 1000)
        let filename = "cua-\(pid)-\(timestamp)-\(UUID().uuidString.prefix(8)).png"
        let filepath = (screenshotDir as NSString).appendingPathComponent(filename)

        var args = ["-x", "-o"]
        if let win = targetWindow {
            args.append(contentsOf: ["-l", "\(win.id)"])
        } else if let wid = targetWindowId {
            args.append(contentsOf: ["-l", "\(wid)"])
        }
        args.append(filepath)

        return try runScreencapture(args: args, filepath: filepath)
    }

    private func handleCaptureDesktop(_ params: [String: Any]) throws -> [String: Any] {
        guard CGPreflightScreenCaptureAccess() else {
            throw BridgeError(
                code: "PERMISSION_DENIED_SCREEN_RECORDING",
                message: "缺少屏幕录制权限（Screen Recording）。请前往 系统设置 -> 隐私与安全性 -> 屏幕录制 为当前宿主应用授权。"
            )
        }
        let defaultScreenshotDir = (NSTemporaryDirectory() as NSString).appendingPathComponent("computer-use-screenshots")
        let screenshotDir = (params["screenshotDir"] as? String) ?? defaultScreenshotDir
        try FileManager.default.createDirectory(atPath: screenshotDir, withIntermediateDirectories: true, attributes: nil)

        let timestamp = Int(Date().timeIntervalSince1970 * 1000)
        let filename = "desktop-\(timestamp)-\(UUID().uuidString.prefix(8)).png"
        let filepath = (screenshotDir as NSString).appendingPathComponent(filename)
        return try runScreencapture(args: ["-x", "-o", filepath], filepath: filepath)
    }

    private func readPNGDimensions(atPath path: String) -> (width: Int, height: Int)? {
        guard let fh = FileHandle(forReadingAtPath: path) else { return nil }
        defer { try? fh.close() }
        let header = fh.readData(ofLength: 24)
        guard header.count >= 24 else { return nil }
        // 校验 PNG 魔数 89 50 4E 47 0D 0A 1A 0A
        let magic: [UInt8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]
        for i in 0..<8 {
            if header[i] != magic[i] { return nil }
        }
        let w = (Int(header[16]) << 24) | (Int(header[17]) << 16) | (Int(header[18]) << 8) | Int(header[19])
        let h = (Int(header[20]) << 24) | (Int(header[21]) << 16) | (Int(header[22]) << 8) | Int(header[23])
        return (w, h)
    }

    // MARK: 5. click

    private func handleClick(_ params: [String: Any]) throws -> [String: Any] {
        guard let appQuery = params["app"] as? String else {
            throw BridgeError(code: "INVALID_PARAMS", message: "click 缺少必填参数 app")
        }

        let resolved = try resolveRunningApp(query: appQuery, launchIfNeeded: false)
        activateApp(resolved.app)

        let buttonRaw = ((params["mouse_button"] as? String) ?? "left").lowercased()
        let clickCount = max(1, (params["click_count"] as? Int) ?? 1)
        let durationMs = (params["duration_ms"] as? Double)
            ?? ((params["duration"] as? Double).map { $0 * 1000.0 })
            ?? 0.0
        let modifierKey = params["key"] as? String
        let modifierFlags = try modifierKey.map { try parseKeyChord($0).flags } ?? []

        let (mouseButton, downType, upType, buttonNumber) = try parseMouseButton(buttonRaw)

        if let elementIndex = params["element_index"] as? Int {
            let (_, cached) = try getCachedElement(appQuery: appQuery, elementIndex: elementIndex)
            let isSimpleLeftClick = (mouseButton == .left && clickCount == 1 && modifierFlags.isEmpty && durationMs <= 0)

            if isSimpleLeftClick {
                let err = AXUIElementPerformAction(cached.element, kAXPressAction as CFString)
                if err == .success {
                    return ["clicked": true, "method": "ax_press", "element_index": elementIndex]
                }
            }

            guard let frame = copyAXFrame(cached.element) ?? cached.frame else {
                throw BridgeError(code: "ACTION_FAILED", message: "元素 [\(elementIndex)] 不支持 AXPress 且无法获取屏幕坐标")
            }
            let pt = CGPoint(x: frame.midX, y: frame.midY)
            postMouseClick(at: pt, button: mouseButton, downType: downType, upType: upType, buttonNumber: buttonNumber, clickCount: clickCount, durationMs: durationMs, flags: modifierFlags)
            return ["clicked": true, "method": "cg_event", "element_index": elementIndex, "x": pt.x, "y": pt.y]
        }

        if let x = numberParam(params["x"]), let y = numberParam(params["y"]) {
            let pt = CGPoint(x: x, y: y)
            postMouseClick(at: pt, button: mouseButton, downType: downType, upType: upType, buttonNumber: buttonNumber, clickCount: clickCount, durationMs: durationMs, flags: modifierFlags)
            return ["clicked": true, "method": "cg_event", "x": x, "y": y]
        }

        throw BridgeError(code: "INVALID_PARAMS", message: "click 必须提供 element_index 或 (x, y) 坐标")
    }

    private func parseMouseButton(_ raw: String) throws -> (CGMouseButton, CGEventType, CGEventType, Int64) {
        switch raw {
        case "left", "l":
            return (.left, .leftMouseDown, .leftMouseUp, 0)
        case "right", "r":
            return (.right, .rightMouseDown, .rightMouseUp, 1)
        case "middle", "m":
            return (.center, .otherMouseDown, .otherMouseUp, 2)
        default:
            throw BridgeError(code: "INVALID_PARAMS", message: "不支持的鼠标按键: \(raw)")
        }
    }

    private func postMouseClick(
        at point: CGPoint,
        button: CGMouseButton,
        downType: CGEventType,
        upType: CGEventType,
        buttonNumber: Int64,
        clickCount: Int,
        durationMs: Double,
        flags: CGEventFlags
    ) {
        if let move = CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: point, mouseButton: .left) {
            move.post(tap: .cghidEventTap)
            usleep(12_000)
        }

        for count in 1...clickCount {
            if let down = CGEvent(mouseEventSource: nil, mouseType: downType, mouseCursorPosition: point, mouseButton: button) {
                down.setIntegerValueField(.mouseEventClickState, value: Int64(count))
                if button == .center {
                    down.setIntegerValueField(.mouseEventButtonNumber, value: buttonNumber)
                }
                if !flags.isEmpty {
                    down.flags = flags
                }
                down.post(tap: .cghidEventTap)
            }

            if durationMs > 0 {
                usleep(useconds_t(min(durationMs, 30_000) * 1000.0))
            } else {
                usleep(18_000)
            }

            if let up = CGEvent(mouseEventSource: nil, mouseType: upType, mouseCursorPosition: point, mouseButton: button) {
                up.setIntegerValueField(.mouseEventClickState, value: Int64(count))
                if button == .center {
                    up.setIntegerValueField(.mouseEventButtonNumber, value: buttonNumber)
                }
                if !flags.isEmpty {
                    up.flags = flags
                }
                up.post(tap: .cghidEventTap)
            }

            if count < clickCount {
                usleep(35_000)
            }
        }
    }

    // MARK: 6. drag

    private func handleDrag(_ params: [String: Any]) throws -> [String: Any] {
        guard let appQuery = params["app"] as? String,
              let fromX = numberParam(params["from_x"]),
              let fromY = numberParam(params["from_y"]),
              let toX = numberParam(params["to_x"]),
              let toY = numberParam(params["to_y"]) else {
            throw BridgeError(code: "INVALID_PARAMS", message: "drag 缺少必填参数 app / from_x / from_y / to_x / to_y")
        }

        let resolved = try resolveRunningApp(query: appQuery, launchIfNeeded: false)
        activateApp(resolved.app)

        let steps = min(200, max(2, (params["steps"] as? Int) ?? 20))
        let start = CGPoint(x: fromX, y: fromY)
        let end = CGPoint(x: toX, y: toY)

        if let move = CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: start, mouseButton: .left) {
            move.post(tap: .cghidEventTap)
            usleep(20_000)
        }
        if let down = CGEvent(mouseEventSource: nil, mouseType: .leftMouseDown, mouseCursorPosition: start, mouseButton: .left) {
            down.post(tap: .cghidEventTap)
            usleep(40_000)
        }

        for i in 1...steps {
            let t = Double(i) / Double(steps)
            let pt = CGPoint(
                x: start.x + (end.x - start.x) * t,
                y: start.y + (end.y - start.y) * t
            )
            if let dragged = CGEvent(mouseEventSource: nil, mouseType: .leftMouseDragged, mouseCursorPosition: pt, mouseButton: .left) {
                dragged.post(tap: .cghidEventTap)
            }
            usleep(12_000)
        }

        if let up = CGEvent(mouseEventSource: nil, mouseType: .leftMouseUp, mouseCursorPosition: end, mouseButton: .left) {
            up.post(tap: .cghidEventTap)
        }

        return ["dragged": true, "steps": steps]
    }

    // MARK: 7. scroll

    private func handleScroll(_ params: [String: Any]) throws -> [String: Any] {
        guard let appQuery = params["app"] as? String,
              let directionRaw = params["direction"] as? String else {
            throw BridgeError(code: "INVALID_PARAMS", message: "scroll 缺少必填参数 app 或 direction")
        }

        let resolved = try resolveRunningApp(query: appQuery, launchIfNeeded: false)
        activateApp(resolved.app)

        var targetPoint: CGPoint?
        if let elementIndex = params["element_index"] as? Int {
            let (_, cached) = try getCachedElement(appQuery: appQuery, elementIndex: elementIndex)
            if let frame = copyAXFrame(cached.element) ?? cached.frame {
                targetPoint = CGPoint(x: frame.midX, y: frame.midY)
            }
        } else if let x = numberParam(params["x"]), let y = numberParam(params["y"]) {
            targetPoint = CGPoint(x: x, y: y)
        } else {
            // 若未传坐标，尝试回退到目标应用最前窗口中心
            let pid = resolved.app.processIdentifier
            if let win = collectWindowInfos().first(where: { $0.pid == pid && $0.layer == 0 }) {
                targetPoint = CGPoint(x: win.bounds.midX, y: win.bounds.midY)
            }
        }

        if let pt = targetPoint,
           let move = CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: pt, mouseButton: .left) {
            move.post(tap: .cghidEventTap)
            usleep(15_000)
        }

        let pages = numberParam(params["pages"]) ?? 1.0
        let totalPixels = Int(round(numberParam(params["pixels"]) ?? (pages * 420.0)))

        var totalDX = 0
        var totalDY = 0
        switch directionRaw.lowercased() {
        case "up", "u":
            totalDY = totalPixels
        case "down", "d":
            totalDY = -totalPixels
        case "left", "l":
            totalDX = totalPixels
        case "right", "r":
            totalDX = -totalPixels
        default:
            throw BridgeError(code: "INVALID_PARAMS", message: "不支持的滚动方向: \(directionRaw)")
        }

        // 将大幅滚动拆分为平滑小步，避免单次 delta 过大被目标视图忽略
        let maxChunk = 60
        let steps = max(1, Int(ceil(Double(max(abs(totalDX), abs(totalDY))) / Double(maxChunk))))
        var remainX = totalDX
        var remainY = totalDY

        for i in 0..<steps {
            let leftSteps = steps - i
            let stepX = leftSteps == 1 ? remainX : remainX / leftSteps
            let stepY = leftSteps == 1 ? remainY : remainY / leftSteps
            remainX -= stepX
            remainY -= stepY

            if let event = CGEvent(
                scrollWheelEvent2Source: nil,
                units: .pixel,
                wheelCount: 2,
                wheel1: Int32(stepY),
                wheel2: Int32(stepX),
                wheel3: 0
            ) {
                event.post(tap: .cghidEventTap)
            }
            if steps > 1 {
                usleep(12_000)
            }
        }

        return ["scrolled": true, "direction": directionRaw, "pixels": totalPixels]
    }

    // MARK: 8. set_value

    private func handleSetValue(_ params: [String: Any]) throws -> [String: Any] {
        guard let appQuery = params["app"] as? String,
              let elementIndex = params["element_index"] as? Int,
              let value = params["value"] as? String else {
            throw BridgeError(code: "INVALID_PARAMS", message: "set_value 缺少必填参数 app / element_index / value")
        }

        let resolved = try resolveRunningApp(query: appQuery, launchIfNeeded: false)
        activateApp(resolved.app)

        let (_, cached) = try getCachedElement(appQuery: appQuery, elementIndex: elementIndex)
        _ = AXUIElementSetAttributeValue(cached.element, kAXFocusedAttribute as CFString, kCFBooleanTrue)
        let err = AXUIElementSetAttributeValue(cached.element, kAXValueAttribute as CFString, value as CFTypeRef)
        if err != .success {
            throw BridgeError(code: "ACTION_FAILED", message: "设置元素 [\(elementIndex)] 的值失败 (AXError=\(err.rawValue))")
        }

        return ["set": true, "element_index": elementIndex]
    }

    // MARK: 9. type_text

    private func handleTypeText(_ params: [String: Any]) throws -> [String: Any] {
        guard let appQuery = params["app"] as? String,
              let text = params["text"] as? String else {
            throw BridgeError(code: "INVALID_PARAMS", message: "type_text 缺少必填参数 app 或 text")
        }

        let resolved = try resolveRunningApp(query: appQuery, launchIfNeeded: false)
        activateApp(resolved.app)

        if let elementIndex = params["element_index"] as? Int {
            let (_, cached) = try getCachedElement(appQuery: appQuery, elementIndex: elementIndex)
            let focusErr = AXUIElementSetAttributeValue(cached.element, kAXFocusedAttribute as CFString, kCFBooleanTrue)
            if focusErr != .success, let frame = copyAXFrame(cached.element) ?? cached.frame {
                let pt = CGPoint(x: frame.midX, y: frame.midY)
                postMouseClick(at: pt, button: .left, downType: .leftMouseDown, upType: .leftMouseUp, buttonNumber: 0, clickCount: 1, durationMs: 0, flags: [])
                usleep(30_000)
            }
        }

        // 统一将 \r\n 规整为 \n，逐段通过 Unicode 事件与 Return 键码发送
        let normalized = text.replacingOccurrences(of: "\r\n", with: "\n").replacingOccurrences(of: "\r", with: "\n")
        let segments = normalized.split(separator: "\n", omittingEmptySubsequences: false)

        for (segIdx, segment) in segments.enumerated() {
            if !segment.isEmpty {
                postUnicodeString(String(segment))
            }
            if segIdx < segments.count - 1 {
                postKeyCode(0x24, flags: [], durationMs: 0) // Return
                usleep(10_000)
            }
        }

        return ["typed": true, "length": text.count]
    }

    private func postUnicodeString(_ str: String) {
        let utf16 = Array(str.utf16)
        let maxChunk = 16
        var offset = 0

        while offset < utf16.count {
            var end = min(offset + maxChunk, utf16.count)
            // 避免截断 UTF-16 代理对（例如 Emoji 或生僻字）
            if end < utf16.count && UTF16.isLeadSurrogate(utf16[end - 1]) {
                end -= 1
                if end == offset {
                    end = min(offset + 2, utf16.count)
                }
            }
            let chunk = Array(utf16[offset..<end])
            if let down = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: true),
               let up = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: false) {
                chunk.withUnsafeBufferPointer { buf in
                    if let base = buf.baseAddress {
                        down.keyboardSetUnicodeString(stringLength: chunk.count, unicodeString: base)
                        up.keyboardSetUnicodeString(stringLength: chunk.count, unicodeString: base)
                    }
                }
                down.post(tap: .cghidEventTap)
                usleep(3_000)
                up.post(tap: .cghidEventTap)
                usleep(5_000)
            }
            offset = end
        }
    }

    // MARK: 10. paste

    private func handlePaste(_ params: [String: Any]) throws -> [String: Any] {
        guard let appQuery = params["app"] as? String,
              let text = params["text"] as? String else {
            throw BridgeError(code: "INVALID_PARAMS", message: "paste 缺少必填参数 app 或 text")
        }

        let format = ((params["format"] as? String) ?? "text").lowercased()
        let resolved = try resolveRunningApp(query: appQuery, launchIfNeeded: false)

        let pb = NSPasteboard.general
        // 完整备份原剪贴板中每个 item 的所有 type 与原始二进制 Data
        var backupItems: [[(NSPasteboard.PasteboardType, Data)]] = []
        if let items = pb.pasteboardItems {
            for item in items {
                var pairs: [(NSPasteboard.PasteboardType, Data)] = []
                for type in item.types {
                    if let data = item.data(forType: type) {
                        pairs.append((type, data))
                    }
                }
                if !pairs.isEmpty {
                    backupItems.append(pairs)
                }
            }
        }

        defer {
            pb.clearContents()
            if !backupItems.isEmpty {
                var restored: [NSPasteboardItem] = []
                for pairs in backupItems {
                    let item = NSPasteboardItem()
                    for (type, data) in pairs {
                        item.setData(data, forType: type)
                    }
                    restored.append(item)
                }
                pb.writeObjects(restored)
            }
        }

        pb.clearContents()
        let newItem = NSPasteboardItem()
        if format == "html" {
            if let htmlData = text.data(using: .utf8) {
                newItem.setData(htmlData, forType: .html)
            }
            newItem.setString(text, forType: .string)
            pb.writeObjects([newItem])
        } else {
            newItem.setString(text, forType: .string)
            pb.writeObjects([newItem])
        }

        activateApp(resolved.app)
        usleep(40_000)

        // 发送 Cmd+V（虚拟键码 0x09 对应字母 V）
        postKeyCode(0x09, flags: .maskCommand, durationMs: 0)

        // 等待目标应用完成粘贴读取后再恢复原剪贴板
        usleep(180_000)

        return ["pasted": true, "format": format]
    }

    // MARK: 11. press_key

    private func handlePressKey(_ params: [String: Any]) throws -> [String: Any] {
        guard let appQuery = params["app"] as? String,
              let keySpec = params["key"] as? String,
              !keySpec.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            throw BridgeError(code: "INVALID_PARAMS", message: "press_key 缺少必填参数 app 或 key")
        }

        let resolved = try resolveRunningApp(query: appQuery, launchIfNeeded: false)
        activateApp(resolved.app)

        let durationMs = (params["duration_ms"] as? Double)
            ?? ((params["duration"] as? Double).map { $0 * 1000.0 })
            ?? 0.0

        let resolution = try parseKeyChord(keySpec)
        if let code = resolution.keyCode {
            postKeyCode(code, flags: resolution.flags, durationMs: durationMs)
        } else if !resolution.flags.isEmpty {
            // 仅按修饰键时选用对应主修饰键码触发
            let modCode = fallbackModifierKeyCode(for: resolution.flags)
            postKeyCode(modCode, flags: resolution.flags, durationMs: durationMs)
        } else {
            throw BridgeError(code: "INVALID_PARAMS", message: "无法解析按键表达式: \(keySpec)")
        }

        return ["pressed": true, "key": keySpec]
    }

    private func fallbackModifierKeyCode(for flags: CGEventFlags) -> CGKeyCode {
        if flags.contains(.maskCommand) { return 0x37 }
        if flags.contains(.maskControl) { return 0x3B }
        if flags.contains(.maskAlternate) { return 0x3A }
        if flags.contains(.maskShift) { return 0x38 }
        if flags.contains(.maskSecondaryFn) { return 0x3F }
        return 0x37
    }

    private func postKeyCode(_ keyCode: CGKeyCode, flags: CGEventFlags, durationMs: Double) {
        if let down = CGEvent(keyboardEventSource: nil, virtualKey: keyCode, keyDown: true) {
            if !flags.isEmpty {
                down.flags = flags
            }
            down.post(tap: .cghidEventTap)
        }

        if durationMs > 0 {
            usleep(useconds_t(min(durationMs, 30_000) * 1000.0))
        } else {
            usleep(15_000)
        }

        if let up = CGEvent(keyboardEventSource: nil, virtualKey: keyCode, keyDown: false) {
            if !flags.isEmpty {
                up.flags = flags
            }
            up.post(tap: .cghidEventTap)
        }
    }

    private func parseKeyChord(_ spec: String) throws -> KeyResolution {
        // 兼容末尾为 "+" 的组合键，例如 "cmd++"
        var rawTokens: [String] = []
        if spec == "+" {
            rawTokens = ["+"]
        } else if spec.hasSuffix("++") {
            let prefix = String(spec.dropLast(2))
            rawTokens = prefix.split(separator: "+", omittingEmptySubsequences: true).map { String($0) }
            rawTokens.append("+")
        } else {
            rawTokens = spec.split(separator: "+", omittingEmptySubsequences: true).map { String($0) }
        }

        let tokens = rawTokens.map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
        if tokens.isEmpty {
            throw BridgeError(code: "INVALID_PARAMS", message: "按键表达式为空")
        }

        var flags: CGEventFlags = []
        var nonModifiers: [String] = []

        for token in tokens {
            let lower = token.lowercased()
            switch lower {
            case "super", "super_l", "super_r", "cmd", "command", "meta", "meta_l", "meta_r", "win":
                flags.insert(.maskCommand)
            case "ctrl", "control", "control_l", "control_r":
                flags.insert(.maskControl)
            case "alt", "alt_l", "alt_r", "option", "opt":
                flags.insert(.maskAlternate)
            case "shift", "shift_l", "shift_r":
                flags.insert(.maskShift)
            case "fn":
                flags.insert(.maskSecondaryFn)
            default:
                nonModifiers.append(token)
            }
        }

        if nonModifiers.isEmpty {
            return KeyResolution(keyCode: nil, flags: flags)
        }

        if nonModifiers.count > 1 {
            throw BridgeError(code: "INVALID_PARAMS", message: "按键组合包含多个非修饰键: \(spec)")
        }

        let mainToken = nonModifiers[0]
        let (code, extraFlags) = try resolveSingleKey(mainToken, hasExistingModifiers: !flags.isEmpty)
        flags.formUnion(extraFlags)
        return KeyResolution(keyCode: code, flags: flags)
    }

    private func resolveSingleKey(_ token: String, hasExistingModifiers: Bool) throws -> (CGKeyCode, CGEventFlags) {
        // 处理单个字符（区分大小写符号与字母）
        if token.count == 1 {
            let ch = token.first!
            // 大写字母：若无显式组合键则附带 Shift；若有组合键（如 cmd+C）通常视为按 c 键本身除非显式写了 shift
            if let scalar = ch.unicodeScalars.first {
                if scalar.value >= 65 && scalar.value <= 90 { // A-Z
                    let lowerChar = Character(UnicodeScalar(scalar.value + 32)!)
                    if let code = asciiKeyCodeMap[lowerChar] {
                        return (code, hasExistingModifiers ? [] : .maskShift)
                    }
                }
                if let code = asciiKeyCodeMap[ch] {
                    return (code, [])
                }
                if let (code, needShift) = shiftedSymbolMap[ch] {
                    return (code, needShift ? .maskShift : [])
                }
            }
        }

        let lower = token.lowercased()
        if let mapped = namedKeyCodeMap[lower] {
            return mapped
        }

        throw BridgeError(code: "INVALID_PARAMS", message: "不支持的按键名: \(token)")
    }

    private let asciiKeyCodeMap: [Character: CGKeyCode] = [
        "a": 0x00, "s": 0x01, "d": 0x02, "f": 0x03, "h": 0x04, "g": 0x05, "z": 0x06, "x": 0x07,
        "c": 0x08, "v": 0x09, "b": 0x0B, "q": 0x0C, "w": 0x0D, "e": 0x0E, "r": 0x0F, "y": 0x10,
        "t": 0x11, "1": 0x12, "2": 0x13, "3": 0x14, "4": 0x15, "6": 0x16, "5": 0x17, "=": 0x18,
        "9": 0x19, "7": 0x1A, "-": 0x1B, "8": 0x1C, "0": 0x1D, "]": 0x1E, "o": 0x1F, "u": 0x20,
        "[": 0x21, "i": 0x22, "p": 0x23, "l": 0x25, "j": 0x26, "'": 0x27, "k": 0x28, ";": 0x29,
        "\\": 0x2A, ",": 0x2B, "/": 0x2C, "n": 0x2D, "m": 0x2E, ".": 0x2F, "`": 0x32, " ": 0x31
    ]

    private let shiftedSymbolMap: [Character: (CGKeyCode, Bool)] = [
        "!": (0x12, true), "@": (0x13, true), "#": (0x14, true), "$": (0x15, true), "%": (0x17, true),
        "^": (0x16, true), "&": (0x1A, true), "*": (0x1C, true), "(": (0x19, true), ")": (0x1D, true),
        "_": (0x1B, true), "+": (0x18, true), "{": (0x21, true), "}": (0x1E, true), "|": (0x2A, true),
        ":": (0x29, true), "\"": (0x27, true), "<": (0x2B, true), ">": (0x2F, true), "?": (0x2C, true),
        "~": (0x32, true)
    ]

    private let namedKeyCodeMap: [String: (CGKeyCode, CGEventFlags)] = [
        "return": (0x24, []), "enter": (0x24, []), "kp_enter": (0x4C, []),
        "tab": (0x30, []), "iso_left_tab": (0x30, .maskShift),
        "escape": (0x35, []), "esc": (0x35, []),
        "backspace": (0x33, []),
        "delete": (0x75, []),
        "space": (0x31, []),
        "caps_lock": (0x39, []),
        "up": (0x7E, []), "down": (0x7D, []), "left": (0x7B, []), "right": (0x7C, []),
        "home": (0x73, []), "end": (0x77, []),
        "page_up": (0x74, []), "pageup": (0x74, []), "prior": (0x74, []),
        "page_down": (0x79, []), "pagedown": (0x79, []), "next": (0x79, []),
        "f1": (0x7A, []), "f2": (0x78, []), "f3": (0x63, []), "f4": (0x76, []),
        "f5": (0x60, []), "f6": (0x61, []), "f7": (0x62, []), "f8": (0x64, []),
        "f9": (0x65, []), "f10": (0x6D, []), "f11": (0x67, []), "f12": (0x6F, []),
        "kp_0": (0x52, []), "numpad_0": (0x52, []),
        "kp_1": (0x53, []), "numpad_1": (0x53, []),
        "kp_2": (0x54, []), "numpad_2": (0x54, []),
        "kp_3": (0x55, []), "numpad_3": (0x55, []),
        "kp_4": (0x56, []), "numpad_4": (0x56, []),
        "kp_5": (0x57, []), "numpad_5": (0x57, []),
        "kp_6": (0x58, []), "numpad_6": (0x58, []),
        "kp_7": (0x59, []), "numpad_7": (0x59, []),
        "kp_8": (0x5B, []), "numpad_8": (0x5B, []),
        "kp_9": (0x5C, []), "numpad_9": (0x5C, []),
        "kp_decimal": (0x41, []), "kp_multiply": (0x43, []), "kp_add": (0x45, []),
        "kp_divide": (0x4B, []), "kp_subtract": (0x4E, []), "kp_equal": (0x51, []),
        // 常见 X11 keysym 符号名称
        "period": (0x2F, []), "comma": (0x2B, []), "slash": (0x2C, []), "backslash": (0x2A, []),
        "minus": (0x1B, []), "equal": (0x18, []), "plus": (0x18, .maskShift),
        "bracketleft": (0x21, []), "bracketright": (0x1E, []),
        "braceleft": (0x21, .maskShift), "braceright": (0x1E, .maskShift),
        "semicolon": (0x29, []), "colon": (0x29, .maskShift),
        "apostrophe": (0x27, []), "quotedbl": (0x27, .maskShift),
        "grave": (0x32, []), "asciitilde": (0x32, .maskShift),
        "less": (0x2B, .maskShift), "greater": (0x2F, .maskShift),
        "question": (0x2C, .maskShift), "exclam": (0x12, .maskShift),
        "at": (0x13, .maskShift), "numbersign": (0x14, .maskShift),
        "dollar": (0x15, .maskShift), "percent": (0x17, .maskShift),
        "asciicircum": (0x16, .maskShift), "ampersand": (0x1A, .maskShift),
        "asterisk": (0x1C, .maskShift), "parenleft": (0x19, .maskShift),
        "parenright": (0x1D, .maskShift), "underscore": (0x1B, .maskShift),
        "bar": (0x2A, .maskShift)
    ]

    // MARK: 12. select_text

    private func handleSelectText(_ params: [String: Any]) throws -> [String: Any] {
        guard let appQuery = params["app"] as? String,
              let elementIndex = params["element_index"] as? Int,
              let text = params["text"] as? String else {
            throw BridgeError(code: "INVALID_PARAMS", message: "select_text 缺少必填参数 app / element_index / text")
        }

        let prefix = (params["prefix"] as? String) ?? ""
        let suffix = (params["suffix"] as? String) ?? ""
        let selectionType = ((params["selection_type"] as? String) ?? "text").lowercased()

        let resolved = try resolveRunningApp(query: appQuery, launchIfNeeded: false)
        activateApp(resolved.app)

        let (_, cached) = try getCachedElement(appQuery: appQuery, elementIndex: elementIndex)
        guard let fullValue = copyAXValueAsString(cached.element) else {
            throw BridgeError(code: "TEXT_NOT_FOUND", message: "元素 [\(elementIndex)] 未暴露可读文本值 (kAXValueAttribute)")
        }

        let nsFull = fullValue as NSString
        let pattern = prefix + text + suffix
        let matchRange = nsFull.range(of: pattern)
        guard matchRange.location != NSNotFound else {
            throw BridgeError(code: "TEXT_NOT_FOUND", message: "在元素 [\(elementIndex)] 文本中未找到目标片段: \(pattern)")
        }

        let prefixLen = (prefix as NSString).length
        let textLen = (text as NSString).length
        let targetLocation = matchRange.location + prefixLen

        var cfRange: CFRange
        switch selectionType {
        case "text":
            cfRange = CFRange(location: targetLocation, length: textLen)
        case "cursor_before":
            cfRange = CFRange(location: targetLocation, length: 0)
        case "cursor_after":
            cfRange = CFRange(location: targetLocation + textLen, length: 0)
        default:
            throw BridgeError(code: "INVALID_PARAMS", message: "不支持的 selection_type: \(selectionType)")
        }

        _ = AXUIElementSetAttributeValue(cached.element, kAXFocusedAttribute as CFString, kCFBooleanTrue)
        guard let axRangeVal = AXValueCreate(.cfRange, &cfRange) else {
            throw BridgeError(code: "INTERNAL_ERROR", message: "创建 AXValue CFRange 失败")
        }

        let err = AXUIElementSetAttributeValue(cached.element, kAXSelectedTextRangeAttribute as CFString, axRangeVal)
        if err != .success {
            throw BridgeError(code: "ACTION_FAILED", message: "设置选中文本范围失败 (AXError=\(err.rawValue))")
        }

        return [
            "selected": true,
            "location": cfRange.location,
            "length": cfRange.length
        ]
    }

    // MARK: 13. perform_secondary_action

    private func handlePerformSecondaryAction(_ params: [String: Any]) throws -> [String: Any] {
        guard let appQuery = params["app"] as? String,
              let elementIndex = params["element_index"] as? Int,
              let requestedAction = params["action"] as? String else {
            throw BridgeError(code: "INVALID_PARAMS", message: "perform_secondary_action 缺少必填参数 app / element_index / action")
        }

        let resolved = try resolveRunningApp(query: appQuery, launchIfNeeded: false)
        activateApp(resolved.app)

        let (_, cached) = try getCachedElement(appQuery: appQuery, elementIndex: elementIndex)
        let supported = copyAXActionNames(cached.element)

        guard let matchedAction = matchAXAction(requested: requestedAction, supported: supported) else {
            let listText = supported.isEmpty ? "[]" : "[\(supported.joined(separator: ", "))]"
            throw BridgeError(
                code: "ACTION_NOT_SUPPORTED",
                message: "元素 [\(elementIndex)] 不支持操作 \"\(requestedAction)\"。该元素实际支持的辅助功能操作为: \(listText)"
            )
        }

        let err = AXUIElementPerformAction(cached.element, matchedAction as CFString)
        if err != .success {
            throw BridgeError(code: "ACTION_FAILED", message: "执行辅助功能操作 \(matchedAction) 失败 (AXError=\(err.rawValue))")
        }

        return ["performed": true, "action": matchedAction, "element_index": elementIndex]
    }

    private func matchAXAction(requested: String, supported: [String]) -> String? {
        if supported.isEmpty { return nil }
        let trimmed = requested.trimmingCharacters(in: .whitespacesAndNewlines)

        // 1. 精确匹配
        if supported.contains(trimmed) {
            return trimmed
        }

        // 2. 忽略大小写与 ax 前缀匹配
        let lower = trimmed.lowercased()
        let compact = lower.replacingOccurrences(of: " ", with: "").replacingOccurrences(of: "_", with: "").replacingOccurrences(of: "-", with: "")

        for candidate in supported {
            let candLower = candidate.lowercased()
            let candCompact = candLower.replacingOccurrences(of: " ", with: "").replacingOccurrences(of: "_", with: "")
            if candLower == lower || candCompact == compact || candCompact == "ax" + compact {
                return candidate
            }
        }

        // 3. 常见友好别名映射表（仅当目标元素真实暴露该 AX action 时才命中）
        let aliasMap: [String: [String]] = [
            "press": ["AXPress"],
            "click": ["AXPress"],
            "showmenu": ["AXShowMenu"],
            "contextmenu": ["AXShowMenu"],
            "expand": ["AXDisclose", "AXExpand"],
            "collapse": ["AXDisclose", "AXCollapse"],
            "disclose": ["AXDisclose"],
            "toggle": ["AXDisclose", "AXPress"],
            "raise": ["AXRaise"],
            "increment": ["AXIncrement"],
            "decrement": ["AXDecrement"],
            "confirm": ["AXConfirm"],
            "cancel": ["AXCancel"],
            "pick": ["AXPick"],
            "scrollup": ["AXScrollUpByPage", "AXScrollUp"],
            "scrolldown": ["AXScrollDownByPage", "AXScrollDown"],
            "scrollleft": ["AXScrollLeftByPage", "AXScrollLeft"],
            "scrollright": ["AXScrollRightByPage", "AXScrollRight"],
            "showalternatedu": ["AXShowAlternateUI"],
            "showalternateui": ["AXShowAlternateUI"],
            "showdefaultui": ["AXShowDefaultUI"]
        ]

        if let candidates = aliasMap[compact] {
            for c in candidates {
                if let found = supported.first(where: { $0.caseInsensitiveCompare(c) == .orderedSame }) {
                    return found
                }
            }
        }

        return nil
    }

    // MARK: 14. reset

    private func handleReset() -> [String: Any] {
        axCache.removeAll()
        appKeyAliases.removeAll()
        return ["reset": true]
    }

    // MARK: AX 属性读取辅助

    private func copyAXString(_ element: AXUIElement, attribute: CFString) -> String? {
        var value: AnyObject?
        let err = AXUIElementCopyAttributeValue(element, attribute, &value)
        guard err == .success, let str = value as? String else {
            return nil
        }
        return str
    }

    private func copyAXValueAsString(_ element: AXUIElement) -> String? {
        var value: AnyObject?
        let err = AXUIElementCopyAttributeValue(element, kAXValueAttribute as CFString, &value)
        guard err == .success, let val = value else {
            return nil
        }
        if let s = val as? String {
            return s
        }
        if let num = val as? NSNumber {
            return num.stringValue
        }
        return nil
    }

    private func copyAXBool(_ element: AXUIElement, attribute: CFString) -> Bool? {
        var value: AnyObject?
        let err = AXUIElementCopyAttributeValue(element, attribute, &value)
        guard err == .success else { return nil }
        if let b = value as? Bool { return b }
        if let num = value as? NSNumber { return num.boolValue }
        return nil
    }

    private func copyAXElement(_ element: AXUIElement, attribute: CFString) -> AXUIElement? {
        var value: AnyObject?
        let err = AXUIElementCopyAttributeValue(element, attribute, &value)
        guard err == .success, let val = value else { return nil }
        if CFGetTypeID(val) == AXUIElementGetTypeID() {
            return (val as! AXUIElement)
        }
        return nil
    }

    private func copyAXElements(_ element: AXUIElement, attribute: CFString) -> [AXUIElement] {
        var value: AnyObject?
        let err = AXUIElementCopyAttributeValue(element, attribute, &value)
        guard err == .success, let arr = value as? [AnyObject] else {
            return []
        }
        var result: [AXUIElement] = []
        for item in arr {
            if CFGetTypeID(item) == AXUIElementGetTypeID() {
                result.append(item as! AXUIElement)
            }
        }
        return result
    }

    private func copyAXFrame(_ element: AXUIElement) -> CGRect? {
        var posRef: AnyObject?
        var sizeRef: AnyObject?
        guard AXUIElementCopyAttributeValue(element, kAXPositionAttribute as CFString, &posRef) == .success,
              AXUIElementCopyAttributeValue(element, kAXSizeAttribute as CFString, &sizeRef) == .success,
              let posVal = posRef,
              let sizeVal = sizeRef,
              CFGetTypeID(posVal) == AXValueGetTypeID(),
              CFGetTypeID(sizeVal) == AXValueGetTypeID() else {
            return nil
        }

        var pt = CGPoint.zero
        var sz = CGSize.zero
        let okPos = AXValueGetValue(posVal as! AXValue, .cgPoint, &pt)
        let okSize = AXValueGetValue(sizeVal as! AXValue, .cgSize, &sz)
        guard okPos && okSize else { return nil }
        return CGRect(origin: pt, size: sz)
    }

    private func copyAXActionNames(_ element: AXUIElement) -> [String] {
        var namesRef: CFArray?
        let err = AXUIElementCopyActionNames(element, &namesRef)
        guard err == .success, let names = namesRef as? [String] else {
            return []
        }
        return names
    }

    private func numberParam(_ val: Any?) -> Double? {
        if let d = val as? Double { return d }
        if let i = val as? Int { return Double(i) }
        if let n = val as? NSNumber { return n.doubleValue }
        return nil
    }

    private func truncateText(_ s: String, limit: Int) -> String {
        if s.count <= limit { return s }
        return String(s.prefix(limit)) + "..."
    }

    private func escapeQuoted(_ s: String) -> String {
        return s
            .replacingOccurrences(of: "\\", with: "\\\\")
            .replacingOccurrences(of: "\"", with: "\\\"")
            .replacingOccurrences(of: "\n", with: "\\n")
            .replacingOccurrences(of: "\r", with: "\\r")
    }
}

// MARK: - 主事件循环（按行读取 stdin NDJSON）

func runMainLoop() {
    let bridge = MacOSCuaBridge()
    let stdinHandle = FileHandle.standardInput
    var buffer = Data()
    let newline: UInt8 = 0x0A

    while true {
        let chunk = stdinHandle.availableData
        if chunk.isEmpty {
            // EOF，处理缓冲中可能残留的最后一行并退出
            if !buffer.isEmpty {
                processLineData(buffer, with: bridge)
            }
            break
        }
        buffer.append(chunk)

        while let idx = buffer.firstIndex(of: newline) {
            let lineData = buffer.subdata(in: 0..<idx)
            buffer.removeSubrange(0...idx)
            processLineData(lineData, with: bridge)
        }
    }
}

func processLineData(_ rawData: Data, with bridge: MacOSCuaBridge) {
    // 去掉可能存在的尾部 \r
    var data = rawData
    if data.last == 0x0D {
        data.removeLast()
    }
    guard let lineStr = String(data: data, encoding: .utf8) else {
        sendError(id: nil, code: "INVALID_JSON", message: "请求行不是有效的 UTF-8 编码")
        return
    }
    let trimmed = lineStr.trimmingCharacters(in: .whitespacesAndNewlines)
    if trimmed.isEmpty {
        return
    }

    do {
        guard let parsed = try JSONSerialization.jsonObject(with: Data(trimmed.utf8), options: []) as? [String: Any] else {
            sendError(id: nil, code: "INVALID_JSON", message: "NDJSON 请求必须是 JSON 对象")
            return
        }
        bridge.handleRequest(parsed)
    } catch {
        sendError(id: nil, code: "INVALID_JSON", message: "JSON 解析失败: \(error.localizedDescription)")
    }
}

runMainLoop()
