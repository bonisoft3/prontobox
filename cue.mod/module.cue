// This tree's module in the monorepo and in its mirror. The releases under
// `deps` are what the mirror resolves from the Central Registry; in the
// monorepo local-module.cue replaces each with the checkout's tree.
module: "github.com/bonisoft3/prontobox@v0"

language: {
	version: "v0.18.0"
}

source: {
	kind: "git"
}

deps: {
	"github.com/bonisoft3/bayt@v0": {
		v:       "v0.82.0"
		default: true
	}
	"github.com/bonisoft3/mecha@v0": {
		v:       "v0.60.0"
		default: true
	}
	"github.com/bonisoft3/omnishell@v0": {
		v:       "v0.60.0"
		default: true
	}
	"github.com/bonisoft3/pronto@v1": {
		v:       "v1.45.1"
		default: true
	}
	"github.com/bonisoft3/sayt@v0": {
		v:       "v0.52.0"
		default: true
	}
}
