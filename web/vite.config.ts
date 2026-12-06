import tailwindcss from "@tailwindcss/vite";
import { tanstackRouter } from "@tanstack/router-plugin/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

// The SPA is embedded in the Rust binary (crates/ob-server, feature `webui`) and served at /ui.
export default defineConfig({
  base: "/ui/",
  // autoCodeSplitting stays off: the plugin emits import('<absolute path>') in single quotes, which breaks
  // when the checkout path contains an apostrophe (it does on the owner's SSD). The bundle is small.
  plugins: [tanstackRouter({ target: "react" }), react(), tailwindcss()],
  build: {
    outDir: "../crates/ob-server/webui/dist",
    emptyOutDir: true,
  },
  server: {
    port: 5173,
    proxy: {
      "/api": { target: process.env.ONEBRIDGE_URL ?? "http://127.0.0.1:20140", changeOrigin: false },
    },
  },
  test: {
    environment: "jsdom",
  },
});
