type Reply = { saved: boolean; token?: string; error?: string };
type Bridge = EventTarget & { postMessage: (value: unknown) => void };
const bridge = (window as any).chrome?.webview as Bridge | undefined;
export const profileUser = document.querySelector<HTMLMetaElement>(
  "meta[name=studio-user]",
)?.content;
export function credentials(
  action: "status" | "forget" | "login" | "remember",
  password?: string,
): Promise<Reply> {
  return desktopRequest<Reply>({ action, password });
}
export function desktopRequest<T>(
  request: Record<string, unknown>,
  timeoutMs = 20000,
): Promise<T> {
  return new Promise((resolve, reject) => {
    if (!bridge || !profileUser)
      return reject(Error("Desktop credentials unavailable."));
    const id = crypto.randomUUID();
    function receive(event: Event) {
      const response = (event as MessageEvent).data;
      if (response?.id !== id) return;
      cleanup();
      if (response.error) reject(Error(response.error));
      else resolve(response);
    }
    function cleanup() {
      bridge!.removeEventListener("message", receive);
      clearTimeout(timeout);
    }
    const timeout = setTimeout(() => {
      cleanup();
      reject(Error("Windows request timed out."));
    }, timeoutMs);
    bridge.addEventListener("message", receive);
    bridge.postMessage({ id, ...request });
  });
}
