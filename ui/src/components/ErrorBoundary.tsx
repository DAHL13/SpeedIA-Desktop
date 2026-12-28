import { Component, type ErrorInfo, type ReactNode } from "react";

import i18n from "../i18n";
import { OrbiMascot } from "./ui/OrbiMascot";

interface ErrorBoundaryProps {
  children: ReactNode;
}

interface ErrorBoundaryState {
  hasError: boolean;
  errorMessage: string;
}

/**
 * Top-level React ErrorBoundary preventing unhandled render errors from collapsing
 * the desktop window or local web panel to a blank screen.
 */
export class ErrorBoundary extends Component<
  ErrorBoundaryProps,
  ErrorBoundaryState
> {
  public override state: ErrorBoundaryState = {
    hasError: false,
    errorMessage: "",
  };

  public static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return {
      hasError: true,
      errorMessage: error.message || String(error),
    };
  }

  public override componentDidCatch(_error: Error, _info: ErrorInfo): void {
    // Error details stay strictly local; zero remote telemetry.
  }

  private handleReload = (): void => {
    window.location.reload();
  };

  public override render(): ReactNode {
    if (!this.state.hasError) {
      return this.props.children;
    }

    return (
      <main className="app-shell">
        <section className="card coss-frame-shell" role="alert">
          <div className="coss-frame-panel error-boundary-panel">
            <OrbiMascot variant="error" size={84} />
            <h1 className="app-title">{i18n.t("errorBoundary.title")}</h1>
            <p className="muted-note">{i18n.t("errorBoundary.description")}</p>
            {this.state.errorMessage && (
              <pre className="command-box" tabIndex={0}>
                {this.state.errorMessage}
              </pre>
            )}
            <div className="action-row">
              <button
                type="button"
                className="btn btn-primary"
                onClick={this.handleReload}
              >
                {i18n.t("errorBoundary.reload")}
              </button>
            </div>
          </div>
        </section>
      </main>
    );
  }
}
