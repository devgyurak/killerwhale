// @ts-check
import starlight from "@astrojs/starlight";
import { defineConfig } from "astro/config";

export default defineConfig({
  site: process.env.SITE_URL ?? "https://killerwhale.devgyurak.com",
  // Icons of the window come from crates/kw-gui/assets, so that the site shows the same ones.
  vite: { server: { fs: { allow: [".."] } } },
  devToolbar: { enabled: false },
  integrations: [
    starlight({
      title: "killerwhale",
      favicon: "/repo/web/favicon.svg",
      logo: {
        light: "../assets/logo/svg/horizontal.svg",
        dark: "../assets/logo/svg/horizontal-reversed.svg",
        replacesTitle: true,
      },
      description: "Run coding agents side by side, each in its own git worktree.",
      social: [{ icon: "github", label: "GitHub", href: "https://github.com/devgyurak/killerwhale" }],
      sidebar: [
        { label: "Use it", items: ["docs/get-started", "docs/agents", "docs/command-line", "docs/shortcuts", "docs/teamwork", "docs/your-data"] },
        { label: "How it is built", items: ["docs/architecture", "docs/orca-parity"] },
      ],
      lastUpdated: false,
      customCss: ["./src/styles/fonts.css", "./src/styles/tokens.css", "./src/styles/docs.css"],
    }),
  ],
});
