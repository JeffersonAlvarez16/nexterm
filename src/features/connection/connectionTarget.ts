import type { AuthMethodConfig, ConnectionProfile, UserCredential } from "../../lib/types";

export type ExpectedConnectionTarget = Pick<ConnectionProfile, "host" | "port" | "jumpHost">
	& Pick<UserCredential, "username" | "authMethod">;

export function targetFromProfile(
	{ host, port, jumpHost }: ConnectionProfile,
	{ username, authMethod }: UserCredential,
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
	const { jumpHost: x } = a;
	const { jumpHost: y } = b;
	if (!x || !y) return !x && !y;
	return x.id === y.id && x.host === y.host && x.port === y.port && x.user === y.user && sameAuth(x.authMethod, y.authMethod);
}
