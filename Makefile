IMAGE ?= ext2.raw

.PHONY: build run init-disk selftest
build:
	bash scripts/build.sh
init-disk:
	bash scripts/init-ext2.sh "$(IMAGE)"
run:
	bash scripts/run-shell.sh "$(IMAGE)"
selftest:
	scripts/selftest.sh lab14
