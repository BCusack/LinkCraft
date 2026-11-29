import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

interface CoreInfo {
  version: string;
  protocol_version: number;
}

export default function App() {
  const [info, setInfo] = useState<CoreInfo | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    invoke<CoreInfo>("core_info").then(setInfo, (e) => setError(String(e)));
  }, []);

  return (
    <main style={{ fontFamily: "system-ui, sans-serif", padding: "2rem" }}>
      <h1>LinkCraft</h1>
      {info && (
        <p>
          Core {info.version} · KDE Connect protocol v{info.protocol_version}
        </p>
      )}
      {error && <p role="alert">Core unavailable: {error}</p>}
    </main>
  );
}
