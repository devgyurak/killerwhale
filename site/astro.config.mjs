// @ts-check
import starlight from "@astrojs/starlight";
import { defineConfig } from "astro/config";

const site = process.env.SITE_URL ?? "https://killerwhale.devgyurak.com";

export default defineConfig({
  site,
  // Icons of the window come from crates/kw-gui/assets, so that the site shows the same ones.
  vite: { server: { fs: { allow: [".."] } } },
  devToolbar: { enabled: false },
  // Addresses somebody may type. The documentation has no page of its own above the others.
  redirects: { "/docs": "/docs/get-started/", "/ko/docs": "/docs/get-started/" },
  integrations: [
    starlight({
      title: "Seiren",
      favicon: "/repo/web/favicon.svg",
      logo: {
        light: "../assets/logo/seiren/svg/horizontal.svg",
        dark: "../assets/logo/seiren/svg/horizontal-reversed.svg",
        replacesTitle: true,
      },
      description: "Many voices. One harmony. A development environment for several coding agents at once.",
      head: [
        { tag: "link", attrs: { rel: "apple-touch-icon", href: "/repo/web/apple-touch-icon.png" } },
        // Dark until the reader chooses. Starlight would follow the system; "Auto" in its menu still does, and is saved as "".
        { tag: "script", content: 'if (localStorage.getItem("starlight-theme") === null) localStorage.setItem("starlight-theme", "dark");' },
        // What a shared link shows. Starlight writes the title and the text of each page itself.
        { tag: "meta", attrs: { property: "og:image", content: new URL("/share.png", site).href } },
        { tag: "meta", attrs: { property: "og:image:width", content: "1200" } },
        { tag: "meta", attrs: { property: "og:image:height", content: "630" } },
        { tag: "meta", attrs: { property: "og:image:alt", content: "Many voices. One harmony." } },
      ],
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
