import { queryOptions } from "@tanstack/react-query";
import { api } from "./api";

export const capabilitiesQuery = queryOptions({
  queryKey: ["capabilities"],
  queryFn: api.capabilities,
  staleTime: 60_000,
});

export const keysQuery = queryOptions({ queryKey: ["keys"], queryFn: api.keys.list });
