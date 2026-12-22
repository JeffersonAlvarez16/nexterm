import type { AuthMethodConfig, ConnectionProfile, UserCredential } from "../../lib/types";

export type ExpectedConnectionTarget = Pick<ConnectionProfile, "host" | "port" | "jumpHost">
	& Pick<UserCredential, "username" | "authMethod">;

/** Form-to-connect input; the transient override is not part of the checked destination. */
export type ConnectDestination = ExpectedConnectionTarget & { bastionSecret?: string };

export function targetFromProfile(
	{ host, port, jumpHost }: Pick<ConnectionProfile, "host" | "port" | "jumpHost">,
	{ username, authMethod }: Pick<UserCredential, "username" | "authMethod">,
): ExpectedConnectionTarget {
	return { host, port, username, authMethod, ...(jumpHost ? { jumpHost } : {}) };
}

function sameAuth(a: AuthMethodConfig, b: AuthMethodConfig): boolean {
	switch (a.type) {
		case "publicKey":
			return b.type === "publicKey" && a.privateKeyPath === b.privateKeyPath
				&& a.passphraseInKeychain === b.passphraseInKeychain;
		case "agent":
			return b.type === "agent" && (a.keyId ?? null) === (b.keyId ?? null);
		default:
			return a.type === b.type;
	}
}

export function sameConnectionTarget(a: ExpectedConnectionTarget, b: ExpectedConnectionTarget): boolean {
	if (a.host !== b.host || a.port !== b.port || a.username !== b.username || !sameAuth(a.authMethod, b.authMethod)) {
		return false;
	}
	return sameBastion(a.jumpHost, b.jumpHost);
}

export function sameBastion(x: ConnectionProfile["jumpHost"], y: ConnectionProfile["jumpHost"]): boolean {
	if (!x || !y) return !x && !y;
	return x.id === y.id && x.host === y.host && x.port === y.port && x.user === y.user && sameAuth(x.authMethod, y.authMethod);
}
