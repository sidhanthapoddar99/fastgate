from xdist.scheduler import LoadScheduling


class OrderedWorkers(LoadScheduling):
    @property
    def nodes(self):
        # Worker startup order must not decide which process runs the first attempt.
        return sorted(super().nodes, key=lambda node: node.gateway.id)


def pytest_xdist_make_scheduler(config, log):
    return OrderedWorkers(config, log)
