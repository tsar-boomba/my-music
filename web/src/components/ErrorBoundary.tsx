import { Component, ReactNode } from 'react';
import { LoadError } from './LoadError';

/** A page that breaks says so, the rest stays up */
export class ErrorBoundary extends Component<{ children: ReactNode }, { error?: unknown }> {
	state: { error?: unknown } = {};
	static getDerivedStateFromError = (error: unknown) => ({ error });
	render() {
		return this.state.error ? <LoadError error={this.state.error} /> : this.props.children;
	}
}
