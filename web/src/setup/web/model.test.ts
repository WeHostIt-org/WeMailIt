import { describe, expect, it } from "vitest";

import {
  buildCompleteRequest,
  FIELD,
  initialWebState,
  newProvider,
  parseDomain,
  passwordStrength,
  reviewProblems,
  serverProblems,
  validateAdmin,
  validateMail,
  validateMethods,
  validateWelcome,
  type WebSetupState,
} from "./model.ts";

/** A state that passes every step. */
function complete(): WebSetupState {
  const s = initialWebState();
  return {
    ...s,
    setupCode: "ABCD-EFGH-JKLM",
    codeVerified: true,
    admin: {
      name: "Ada Admin",
      email: "ada@example.test",
      password: "correct horse battery",
      confirm: "correct horse battery",
      twoStep: true,
    },
    mail: { ...s.mail, mailcowHost: "https://mail.example.test/", apiKey: "key-1" },
    sso: {
      ...s.sso,
      providers: [
        {
          ...newProvider(1, "authentik"),
          name: "Example SSO",
          issuer: "https://sso.example.test/application/o/wemailit/",
          clientId: "wemailit",
          clientSecret: "secret-1",
        },
      ],
    },
  };
}

describe("step validation", () => {
  it("requires the Setup Code", () => {
    expect(validateWelcome(initialWebState())[FIELD.setupCode]).toBe(
      "Enter the Setup Code from the server log to continue.",
    );
    expect(validateWelcome(complete())).toEqual({});
  });

  it("checks the administrator", () => {
    const s = complete();
    const with_ = (admin: Partial<WebSetupState["admin"]>) =>
      validateAdmin({ ...s, admin: { ...s.admin, ...admin } });
    expect(with_({ name: " " })[FIELD.adminName]).toMatch(/full name/);
    expect(with_({ email: "" })[FIELD.adminEmail]).toMatch(/email address/);
    expect(with_({ email: "ada@" })[FIELD.adminEmail]).toMatch(/full email address/);
    expect(with_({ password: "", confirm: "" })[FIELD.adminPassword]).toBe("Enter a password.");
    expect(with_({ password: "short", confirm: "short" })[FIELD.adminPassword]).toBe(
      "Use at least 12 characters.",
    );
    expect(with_({ confirm: "" })[FIELD.adminConfirm]).toMatch(/again to confirm/);
    expect(with_({ confirm: "different value" })[FIELD.adminConfirm]).toBe(
      "The passwords do not match.",
    );
    expect(
      with_({ password: "ADA@example.test", confirm: "ADA@example.test" })[FIELD.adminPassword],
    ).toBe("The password cannot be the email address.");
    expect(
      with_({ password: "x".repeat(257), confirm: "x".repeat(257) })[FIELD.adminPassword],
    ).toBe("Use at most 256 characters.");
    expect(validateAdmin(s)).toEqual({});
  });

  it("checks the mail server", () => {
    const s = complete();
    expect(validateMail({ ...s, mail: { ...s.mail, mailcowHost: " " } })[FIELD.mailcowHost]).toBe(
      "Enter the host name of your Mailcow server.",
    );
    const other = { ...s, mail: { ...s.mail, kind: "other" as const, davUrl: "http://dav" } };
    expect(Object.keys(validateMail(other))).toEqual([
      FIELD.otherImap,
      FIELD.otherSmtp,
      FIELD.otherDav,
    ]);
  });

  it("checks sign-in methods and providers", () => {
    const s = complete();
    const mailboxOther = { ...s, mailbox: { ...s.mailbox, hostMode: "other" as const } };
    expect(validateMethods(mailboxOther)[FIELD.mailboxHost]).toMatch(/IMAP host/);
    const skipped = { ...s, mail: { ...s.mail, skipped: true } };
    expect(validateMethods(skipped)[FIELD.mailboxSame]).toMatch(/No mail server is set/);

    const blank = { ...s, sso: { ...s.sso, providers: [newProvider(1)] } };
    expect(Object.keys(validateMethods(blank))).toEqual([
      FIELD.providerName(1),
      FIELD.providerIssuer(1),
      FIELD.providerClientId(1),
      FIELD.providerSecret(1),
    ]);
    const first = s.sso.providers[0] ?? newProvider(1);
    const twins = {
      ...s,
      sso: { ...s.sso, providers: [first, { ...first, key: 2, name: "example sso" }] },
    };
    expect(validateMethods(twins)[FIELD.providerName(2)]).toMatch(/already uses this name/);
    const google = { ...blank.sso.providers[0], ...newProvider(1, "google") };
    expect(
      validateMethods({ ...s, sso: { ...s.sso, providers: [google] } })[FIELD.providerIssuer(1)],
    ).toBeUndefined();
    expect(validateMethods(s)).toEqual({});
  });

  it("rates passwords like the mockup", () => {
    expect(passwordStrength("")).toBe(0);
    expect(passwordStrength("abc")).toBe(1);
    expect(passwordStrength("abcdefghijk1")).toBe(2);
    expect(passwordStrength("Abcdefghij1!")).toBe(3);
    expect(passwordStrength("correct horse battery")).toBe(3);
  });

  it("normalises domains", () => {
    expect(parseDomain(" @Example.TEST ")).toBe("example.test");
    expect(parseDomain("not a domain")).toBeNull();
    expect(parseDomain("localhost")).toBeNull();
  });
});

describe("review problems", () => {
  it("is empty when everything is set", () => {
    expect(reviewProblems(complete())).toEqual([]);
  });

  it("lists every problem with the step that fixes it", () => {
    const s = initialWebState();
    expect(reviewProblems(s).map((p) => [p.message, p.step])).toEqual([
      ["Setup Code is not entered.", "welcome"],
      ["Administrator name or email address is missing or not valid.", "admin"],
      ["Administrator password is missing, shorter than 12 characters, or not confirmed.", "admin"],
      ["Mail server settings are not complete.", "mail"],
      [
        "Mailbox Login needs a mail server. Set one in step 3, or choose a different server in step 4.",
        "mail",
      ],
      ["A single sign-on provider has no button name.", "methods"],
      ["Issuer URL for New Provider is empty or not valid.", "methods"],
      ["Client ID for New Provider is empty.", "methods"],
      ["Client secret for New Provider is empty.", "methods"],
    ]);
  });

  it("ignores methods that are off", () => {
    const s = complete();
    const off = {
      ...s,
      mail: { ...s.mail, skipped: true },
      mailbox: { ...s.mailbox, on: false },
      sso: { ...s.sso, on: false, providers: [newProvider(1)] },
    };
    expect(reviewProblems(off)).toEqual([]);
  });
});

describe("Finish payload", () => {
  it("is the server's SetupCompleteRequest", () => {
    const s = complete();
    const state: WebSetupState = {
      ...s,
      local: { ...s.local, selfRegistration: true, selfRegDomains: "Example.test, @two.test" },
      mailbox: { ...s.mailbox, domains: ["example.test"] },
    };
    expect(buildCompleteRequest(state, "dark")).toEqual({
      general: { language: "en-US", theme: "dark" },
      administrator: {
        name: "Ada Admin",
        email: "ada@example.test",
        password: "correct horse battery",
        twoStepAtFirstSignIn: true,
      },
      mailServer: {
        kind: "mailcow",
        host: "mail.example.test",
        apiKey: "key-1",
        privateNetwork: false,
      },
      signInMethods: {
        localAccounts: {
          enabled: true,
          selfRegistration: true,
          selfRegistrationDomains: ["example.test", "two.test"],
          twoStepPolicy: "administrators_only",
        },
        mailboxLogin: {
          enabled: true,
          server: "mail_server",
          customImap: null,
          allowedDomains: ["example.test"],
          autoAddMailbox: true,
        },
        singleSignOn: {
          enabled: true,
          providers: [
            {
              type: "authentik",
              buttonName: "Example SSO",
              issuer: "https://sso.example.test/application/o/wemailit/",
              clientId: "wemailit",
              clientSecret: "secret-1",
              scopes: ["openid", "email", "profile"],
              emailClaim: "email",
              adminGroup: null,
              newPeople: "create_automatically",
              requireVerifiedEmail: true,
            },
          ],
        },
      },
    });
  });

  it("sends null for a skipped mail server and defaults for methods that are off", () => {
    const s = complete();
    const request = buildCompleteRequest(
      {
        ...s,
        mail: { ...s.mail, skipped: true },
        mailbox: { ...s.mailbox, on: false, hostMode: "other", domains: ["x.test"] },
        sso: { ...s.sso, on: false },
      },
      "system",
    );
    expect(request.mailServer).toBeNull();
    expect(request.signInMethods.mailboxLogin).toEqual({
      enabled: false,
      server: "mail_server",
      customImap: null,
      allowedDomains: [],
      autoAddMailbox: true,
    });
    expect(request.signInMethods.singleSignOn).toEqual({ enabled: false, providers: [] });
    expect(request.signInMethods.localAccounts.enabled).toBe(true);
  });

  it("omits Google's fixed issuer and sends a custom Mailbox Login server", () => {
    const s = complete();
    const google = {
      ...newProvider(1, "google"),
      name: "Google",
      clientId: "c",
      clientSecret: "x",
    };
    const request = buildCompleteRequest(
      {
        ...s,
        mailbox: {
          ...s.mailbox,
          hostMode: "other",
          otherHost: "imap.example.test",
          otherSecurity: "143-starttls",
        },
        sso: { ...s.sso, providers: [google] },
      },
      "system",
    );
    expect(request.signInMethods.mailboxLogin).toMatchObject({
      server: "custom",
      customImap: { host: "imap.example.test", port: 143, security: "starttls" },
    });
    expect(request.signInMethods.singleSignOn.providers[0]).not.toHaveProperty("issuer");
    expect(request.signInMethods.singleSignOn.providers[0]?.emailClaim).toBe("email");
  });

  it("maps a different mail server with ports", () => {
    const s = complete();
    const request = buildCompleteRequest(
      {
        ...s,
        mail: {
          ...s.mail,
          kind: "other",
          imapHost: "imap.example.test",
          imapSecurity: "143-starttls",
          smtpHost: "smtp.example.test",
          smtpSecurity: "587-starttls",
          privateNetwork: true,
        },
      },
      "system",
    );
    expect(request.mailServer).toEqual({
      kind: "other",
      imap: { host: "imap.example.test", port: 143, security: "starttls" },
      smtp: { host: "smtp.example.test", port: 587, security: "starttls" },
      sieveHost: null,
      davUrl: null,
      privateNetwork: true,
    });
  });
});

describe("server field errors", () => {
  it("are placed on the step and field that fix them", () => {
    const s = complete();
    const second = { ...newProvider(7), name: "Second" };
    const state = { ...s, sso: { ...s.sso, providers: [...s.sso.providers, second] } };
    const problem = (field: string) => ({ field, code: "invalid", message: `Bad ${field}` });
    expect(
      serverProblems(state, [
        problem("administrator.password"),
        problem("mailServer.imap.host"),
        problem("signInMethods.singleSignOn.providers[1].issuer"),
        problem("signInMethods.singleSignOn.providers[0].clientSecret"),
        problem("signInMethods.mailboxLogin.server"),
        problem("signInMethods"),
        problem("somethingElse"),
      ]).map((p) => [p.step, p.field]),
    ).toEqual([
      ["admin", FIELD.adminPassword],
      ["mail", FIELD.otherImap],
      ["methods", FIELD.providerIssuer(7)],
      ["methods", FIELD.providerSecret(1)],
      ["methods", FIELD.mailboxSame],
      ["methods", null],
      ["review", null],
    ]);
  });
});
