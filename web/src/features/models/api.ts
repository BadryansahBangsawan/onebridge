// v3 Models feature API extensions. Uses the shared request() helper so peer routing applies.
import { request, type TestResult } from "../../lib/api";

export interface ModelTestRequest {
  model: string;
  account_id?: string;
  prompt?: string;
}

export interface ModelTestResult extends TestResult {
  account_name?: string;
  tokens_per_s?: number;
}

export const modelsApi = {
  test: (body: ModelTestRequest) => request<ModelTestResult>("POST", "/api/admin/models/test", body),
};
