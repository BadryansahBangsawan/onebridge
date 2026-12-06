import { act, renderHook } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { useOnce } from "./useOnce";

describe("useOnce", () => {
  it("drops calls made while the first is still running, then allows the next", async () => {
    let release = () => {};
    const fn = vi.fn(() => new Promise<void>((r) => (release = r)));
    const { result } = renderHook(() => useOnce(fn));
    let first: Promise<void> | undefined;
    act(() => {
      first = result.current();
      void result.current();
    });
    expect(fn).toHaveBeenCalledTimes(1);
    await act(async () => {
      release();
      await first;
    });
    await act(async () => {
      const next = result.current();
      release();
      await next;
    });
    expect(fn).toHaveBeenCalledTimes(2);
  });

  it("does not throw when the action rejects", async () => {
    const { result } = renderHook(() => useOnce(() => Promise.reject(new Error("x"))));
    await expect(result.current()).resolves.toBeUndefined();
  });
});
