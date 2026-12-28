import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";

export function useWindowVisible() {
  const [visible, setVisible] = useState(() => !document.hidden);
  useEffect(() => {
    let disposed = false;
    let inTray = false;
    const update = () => {
      if (!disposed) setVisible(!inTray && !document.hidden);
    };
    const listener = listen<boolean>("main-window-visible", ({ payload }) => {
      inTray = !payload;
      update();
    });
    document.addEventListener("visibilitychange", update);
    update();
    return () => {
      disposed = true;
      document.removeEventListener("visibilitychange", update);
      void listener.then(dispose => dispose()).catch(() => {});
    };
  }, []);
  return visible;
}
