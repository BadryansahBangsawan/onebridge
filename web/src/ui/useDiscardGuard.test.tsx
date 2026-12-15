import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { useDiscardGuard } from "./useDiscardGuard";

beforeAll(() => {
  HTMLDialogElement.prototype.showModal = function showModal() {
    this.setAttribute("open", "");
  };
  HTMLDialogElement.prototype.close = function close() {
    this.removeAttribute("open");
  };
});

afterEach(() => cleanup());

function Harness({ dirty, onProceed }: { dirty: boolean; onProceed: () => void }) {
  const { guard, dialog } = useDiscardGuard(dirty);
  return (
    <div>
      <button type="button" onClick={() => guard(onProceed)}>
        Close me
      </button>
      {dialog}
    </div>
  );
}

describe("useDiscardGuard", () => {
  it("runs proceed at once when clean", () => {
    const onProceed = vi.fn();
    render(<Harness dirty={false} onProceed={onProceed} />);
    fireEvent.click(screen.getByRole("button", { name: "Close me" }));
    expect(onProceed).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("heading", { name: "Discard changes?" })).toBeNull();
  });

  it("asks first when dirty, keeps editing on Cancel, and runs proceed after Discard", async () => {
    const onProceed = vi.fn();
    render(<Harness dirty onProceed={onProceed} />);

    fireEvent.click(screen.getByRole("button", { name: "Close me" }));
    expect(await screen.findByRole("heading", { name: "Discard changes?" })).toBeTruthy();
    expect(onProceed).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("heading", { name: "Discard changes?" })).toBeNull());
    expect(onProceed).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "Close me" }));
    expect(await screen.findByRole("heading", { name: "Discard changes?" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Discard" }));
    await waitFor(() => expect(onProceed).toHaveBeenCalledTimes(1));
  });
});
