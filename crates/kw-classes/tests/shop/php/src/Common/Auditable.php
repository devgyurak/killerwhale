<?php

namespace Shop\Common;

interface Auditable extends \JsonSerializable
{
    const VERSION = 1;

    public function changed(BaseEntity $entity): void;
}

trait Timestamps
{
    private ?\DateTimeImmutable $touchedAt = null;

    public function touch(): static
    {
        return $this;
    }
}
