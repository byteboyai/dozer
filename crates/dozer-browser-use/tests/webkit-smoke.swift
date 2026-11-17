// macOS integration smoke test against real WKWebView, without opening a window or touching Dozer data.
// swift -module-cache-path /tmp/dozer-swift-cache crates/dozer-browser-use/tests/webkit-smoke.swift
import AppKit
import WebKit

final class Loader: NSObject, WKNavigationDelegate {
    var loaded = false
    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) { loaded = true }
}

func waitUntil(_ condition: () -> Bool) {
    let deadline = Date().addingTimeInterval(15)
    while !condition() && Date() < deadline {
        RunLoop.current.run(until: Date().addingTimeInterval(0.01))
    }
    precondition(condition(), "WKWebView timed out")
}

let app = NSApplication.shared
app.setActivationPolicy(.prohibited)
let configuration = WKWebViewConfiguration()
configuration.websiteDataStore = .nonPersistent()
let web = WKWebView(frame: NSRect(x: 0, y: 0, width: 800, height: 600), configuration: configuration)
let loader = Loader()
web.navigationDelegate = loader
let source = try String(contentsOfFile: "crates/dozer-browser-use/src/dom.js", encoding: .utf8)

func evaluate(_ script: String) -> Any {
    var done = false
    var value: Any?
    var failure: Error?
    web.evaluateJavaScript(script) { result, error in
        value = result; failure = error; done = true
    }
    waitUntil { done }
    precondition(failure == nil, "JavaScript failed: \(String(describing: failure))")
    return value ?? NSNull()
}

func operation(_ args: [String: Any], deadline: Double = Date().timeIntervalSince1970 * 1000 + 10000) -> [String: Any] {
    let data = try! JSONSerialization.data(withJSONObject: args)
    let encoded = String(data: data, encoding: .utf8)!
    return evaluate("(\(source))(\(encoded), \(deadline))") as! [String: Any]
}

web.loadHTMLString("""
<html><head><title>Browser Use fixture</title></head><body>
<label>Name <input id="name"></label><input id="file" type="file">
<input id="secret" type="password" value="private-value"><textarea id="readonly" readonly></textarea>
<button id="go" onclick="document.getElementById('result').textContent=document.getElementById('name').value">Submit</button>
<button disabled id="disabled">Disabled</button><div id="result"></div>
<div style="height:2000px">Long page</div></body></html>
""", baseURL: URL(string: "https://browser-use.invalid/"))
waitUntil { loader.loaded }

let observed = operation(["kind": "observe"])
precondition(observed["ok"] as? Bool == true)
let snapshot = observed["data"] as! [String: Any]
let document = snapshot["document_id"] as! String
precondition(snapshot["title"] as? String == "Browser Use fixture")
let elements = snapshot["elements"] as! [[String: Any]]
precondition(elements.count >= 6)
let snapshotJSON = String(data: try! JSONSerialization.data(withJSONObject: snapshot), encoding: .utf8)!
precondition(!snapshotJSON.contains("private-value"), "Snapshot must not expose password input values")
let text = "中文 \"quotes\"\nline two"
let fill = operation(["kind": "fill", "document_id": document, "selector": "#name", "text": text])
precondition(fill["ok"] as? Bool == true)
// A text input sanitizes line breaks according to HTML rules.
precondition(evaluate("document.getElementById('name').value") as? String == text.replacingOccurrences(of: "\n", with: ""))
precondition(operation(["kind": "click", "document_id": document, "selector": "#go"])["ok"] as? Bool == true)
precondition(evaluate("document.getElementById('result').textContent") as? String == text.replacingOccurrences(of: "\n", with: ""))
precondition(operation(["kind": "click", "document_id": "old", "selector": "#go"])["code"] as? String == "stale_document")
precondition(operation(["kind": "click", "document_id": document, "selector": "button"])["code"] as? String == "ambiguous_target")
precondition(operation(["kind": "click", "document_id": document, "selector": "#disabled"])["code"] as? String == "not_interactable")
precondition(operation(["kind": "fill", "document_id": document, "selector": "#file", "text": "/tmp/file"])["code"] as? String == "unsupported_element")
precondition(operation(["kind": "fill", "document_id": document, "selector": "#readonly", "text": "x"])["code"] as? String == "unsupported_element")
precondition(operation(["kind": "click", "document_id": document, "selector": "#go"], deadline: 0)["code"] as? String == "timeout")
precondition(operation(["kind": "scroll", "document_id": document, "x": 0, "y": 300])["ok"] as? Bool == true)
// A real navigation creates a new document identity; old actions must not run there.
loader.loaded = false
web.loadHTMLString("<html><body><button id='go'>New page</button></body></html>", baseURL: URL(string: "https://browser-use.invalid/next"))
waitUntil { loader.loaded }
precondition(operation(["kind": "click", "document_id": document, "selector": "#go"])["code"] as? String == "stale_document")
print("PASS: WKWebView observe, fill, click, scroll, navigation guard, expiry and invalid targets")
