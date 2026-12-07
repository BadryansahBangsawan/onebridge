import type { Query } from "@tanstack/react-query";
import { describe, expect, it } from "vitest";
import { ApiError, type LoginPoll } from "./api";
import { loginPollQuery } from "./queries";

type PollQuery = Query<LoginPoll, Error, LoginPoll, string[]>;

function fakeQuery(data: LoginPoll | undefined, error: Error | null = null): PollQuery {
  return { state: { data, error } } as unknown as PollQuery;
}

describe("loginPollQuery", () => {
  it("keeps polling while pending or before the first response arrives", () => {
    const opts = loginPollQuery("l1", 2000);
    const interval = opts.refetchInterval as (q: PollQuery) => number | false;
    expect(interval(fakeQuery(undefined))).toBe(2000);
    expect(interval(fakeQuery({ id: "l1", state: "pending" }))).toBe(2000);
  });

  it("keeps polling across transient errors, but stops on 404 or terminal login states", () => {
    const opts = loginPollQuery("l1", 2000);
    const interval = opts.refetchInterval as (q: PollQuery) => number | false;
    expect(interval(fakeQuery(undefined, new ApiError(0, "network", "offline")))).toBe(2000);
    expect(interval(fakeQuery(undefined, new ApiError(502, "http_502", "bad gateway")))).toBe(2000);
    expect(interval(fakeQuery(undefined, new ApiError(404, "not_found", "gone")))).toBe(false);
    expect(interval(fakeQuery({ id: "l1", state: "done" }))).toBe(false);
    expect(interval(fakeQuery({ id: "l1", state: "failed" }))).toBe(false);
    expect(interval(fakeQuery({ id: "l1", state: "expired" }))).toBe(false);
    expect(interval(fakeQuery({ id: "l1", state: "cancelled" }))).toBe(false);
  });

  it("clamps missing or sub-500ms intervals to prevent tight loops", () => {
    const opts = loginPollQuery("l1", 0);
    const interval = opts.refetchInterval as (q: PollQuery) => number | false;
    expect(interval(fakeQuery({ id: "l1", state: "pending" }))).toBe(2000);

    const fast = loginPollQuery("l1", 50);
    const fastInterval = fast.refetchInterval as (q: PollQuery) => number | false;
    expect(fastInterval(fakeQuery({ id: "l1", state: "pending" }))).toBe(500);
  });
});
