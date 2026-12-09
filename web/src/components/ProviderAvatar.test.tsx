import { cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { AVATAR_COLORS, AVATAR_TEMPLATES, ProviderAvatar } from "./ProviderAvatar";

afterEach(cleanup);

describe("ProviderAvatar", () => {
  it("exposes all 12 Pairdraw templates and 10 color swatches", () => {
    expect(AVATAR_TEMPLATES.map((t) => t.id)).toEqual([
      "neko",
      "kitsune",
      "usagi",
      "kuma",
      "kero",
      "robo",
      "hantu",
      "slime",
      "tako",
      "fukuro",
      "kumo",
      "saboten",
    ]);
    expect(AVATAR_COLORS).toHaveLength(10);
  });

  it("renders every template as inline SVG tinted by the chosen color", () => {
    for (const tpl of AVATAR_TEMPLATES) {
      const { container, unmount } = render(
        <ProviderAvatar
          name="Fenrir"
          kind="openai-compat"
          profile={{ avatar: tpl.id, color: "#7DD3FC", image_url: null }}
          size={48}
        />,
      );
      const svg = container.querySelector(`svg[data-avatar="${tpl.id}"]`);
      expect(svg).toBeTruthy();
      expect(container.innerHTML.toLowerCase()).toContain("#7dd3fc");
      unmount();
    }
  });

  it("renders letter fallback and uploaded image via profile.image_url", () => {
    const { container, rerender } = render(
      <ProviderAvatar
        name="Fenrir Bridge"
        kind="openai-compat"
        profile={{ avatar: "letter", color: "#D4FF3A", image_url: null }}
        size={40}
      />,
    );
    expect(container.textContent).toBe("FB");

    rerender(
      <ProviderAvatar
        name="Fenrir Bridge"
        kind="openai-compat"
        profile={{ avatar: "upload", color: null, image_url: "/api/admin/providers/fenrir/avatar?v=abc" }}
        size={40}
      />,
    );
    const img = container.querySelector("img");
    expect(img).toBeTruthy();
    expect(img?.getAttribute("src")).toBe("/api/admin/providers/fenrir/avatar?v=abc");
  });
});
