import { useAuthClient } from "../api/clientsContext.ts";
import type { SessionUser, SignInMethods } from "../api/types.ts";
import { SignInCard } from "./SignInCard.tsx";

interface SignInPageProps {
  methods: SignInMethods;
  onSignedIn: (user: SessionUser) => void;
}

/** The web sign-in page: shown when the server is set up and nobody is signed in. */
export function SignInPage({ methods, onSignedIn }: SignInPageProps) {
  const auth = useAuthClient();
  const nothingOn =
    methods.local === "off" && methods.mailbox === "off" && methods.sso.length === 0;

  return (
    <main className="signin-page" id="main">
      {nothingOn ? (
        <section className="signin">
          <h1>Sign In</h1>
          <p className="host">{window.location.host}</p>
          <p className="signin-error" role="alert">
            This server has no sign-in method turned on. Ask your administrator to use the recovery
            sign-in.
          </p>
        </section>
      ) : (
        <SignInCard
          methods={methods}
          host={window.location.host}
          mode="live"
          onSignIn={async (kind, email, password) => {
            const result = await auth.login(kind, email, password);
            if (result.kind === "ok") onSignedIn(result.user);
            return result;
          }}
          onSso={(id) => {
            auth.beginSso(id);
          }}
        />
      )}
    </main>
  );
}
