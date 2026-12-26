import type { AccountRelay } from "./relay";

export interface Env {
  ACCOUNT_RELAY: DurableObjectNamespace<AccountRelay>;
  OIDC_ISSUER: string;
  OIDC_JWKS_URI?: string;
  OIDC_CLIENT_ID: string;
  ALLOWED_ORIGINS: string;
}
