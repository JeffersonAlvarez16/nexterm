import "@testing-library/jest-dom";

// This jsdom environment does not expose window.localStorage, but product code
// (zustand persist middleware, onboarding flag) relies on it. Provide a minimal
// in-memory implementation so persisted stores work in tests.
if (typeof window !== "undefined" && !window.localStorage) {
	const backing = new Map<string, string>();
	const storage: Storage = {
		get length() {
			return backing.size;
		},
		clear: () => backing.clear(),
		getItem: (key) => backing.get(key) ?? null,
		key: (index) => [...backing.keys()][index] ?? null,
		removeItem: (key) => {
			backing.delete(key);
		},
		setItem: (key, value) => {
			backing.set(key, String(value));
		},
	};
	Object.defineProperty(window, "localStorage", { value: storage });
}
