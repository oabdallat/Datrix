# COPR's "make srpm" source method: it runs `make srpm outdir=... spec=...` in a Fedora root that has network access, so
# the crates are vendored here and the RPM itself builds offline. See "COPR" in docs/RELEASING.md.
top     := $(abspath $(dir $(lastword $(MAKEFILE_LIST)))/..)
outdir  ?= $(top)/target/srpm
# RPM versions cannot contain '-'; '~' sorts a pre-release before its release, as in make-rpm.sh.
version := $(subst -,~,$(shell sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' $(top)/Cargo.toml))
tmp     := $(top)/target/copr

srpm:
	command -v cargo >/dev/null && command -v rpmbuild >/dev/null || dnf -y install cargo rpm-build
	test -n "$(version)"
	rm -rf $(tmp) && mkdir -p $(tmp) $(outdir)
	tar -C $(top)/.. --exclude-vcs --exclude=target --exclude=.local --exclude=graphify-out \
	    --transform 's,^[^/]*,datrix-$(version),' -czf $(tmp)/datrix-$(version).tar.gz $(notdir $(top))
	cd $(top) && cargo vendor --locked --quiet $(tmp)/vendor >/dev/null
	tar -C $(tmp) -czf $(tmp)/datrix-$(version)-vendor.tar.gz vendor
	sed 's/@VERSION@/$(version)/' $(top)/packaging/linux/datrix.spec > $(tmp)/datrix.spec
	rpmbuild -bs --define '_sourcedir $(tmp)' --define '_srcrpmdir $(outdir)' $(tmp)/datrix.spec

.PHONY: srpm
