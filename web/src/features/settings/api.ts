// v3 Settings feature API extensions (contract B7). Uses shared request() so peer routing applies.
import { ApiError, api, request } from "../../lib/api";

export interface DoctorCheckItem {
  name: string;
  ok: boolean;
  detail: string;
}

export interface DoctorResponse {
  checks: DoctorCheckItem[];
}

export const settingsApi = {
  /** Calls POST /api/admin/doctor; gracefully falls back to GET /api/admin/system on older servers. */
  runDoctor: async (): Promise<DoctorResponse> => {
    try {
      return await request<DoctorResponse>("POST", "/api/admin/doctor");
    } catch (err) {
      if (err instanceof ApiError && (err.status === 404 || err.status === 405)) {
        const sys = await api.system();
        return {
          checks: sys.doctor.map((c) => ({ name: c.check, ok: c.ok, detail: c.detail })),
        };
      }
      throw err;
    }
  },
};
