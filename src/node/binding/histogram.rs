//! The counts behind the histograms of `perf_hooks`.

use hdrhistogram::Histogram as Counts;
use rquickjs::{
    class::{JsClass, Trace, Tracer, Writable},
    function::This,
    Class, Constructor, Ctx, Exception, JsLifetime, Object, Result,
};

use crate::js::number::to_u64;

pub(super) struct Histogram(Counts<u64>);

// SAFETY: the type has no reference to a context.
unsafe impl<'js> JsLifetime<'js> for Histogram {
    type Changed<'to> = Self;
}

impl<'js> Trace<'js> for Histogram {
    fn trace<'a>(&self, _: Tracer<'a, 'js>) {}
}

impl<'js> JsClass<'js> for Histogram {
    const NAME: &'static str = "Histogram";
    type Mutable = Writable;

    fn constructor(ctx: &Ctx<'js>) -> Result<Option<Constructor<'js>>> {
        Constructor::new_class::<Self, _, _>(ctx.clone(), |ctx: Ctx<'js>, lowest: f64, highest: f64, figures: u8| {
            let counts = Counts::new_with_bounds(to_u64(lowest), to_u64(highest), figures);
            Class::instance(
                ctx.clone(),
                Self(counts.map_err(|error| Exception::throw_range(&ctx, &error.to_string()))?),
            )
        })
        .map(Some)
    }

    fn prototype(ctx: &Ctx<'js>) -> Result<Option<Object<'js>>> {
        type Receiver<'js> = This<Class<'js, Histogram>>;
        let prototype = Object::new(ctx.clone())?;
        super::functions!(ctx, prototype;
            // Whether the value fits.
            "record" => |this: Receiver<'js>, value: f64| {
                Ok::<_, rquickjs::Error>(this.try_borrow_mut()?.0.record(to_u64(value)).is_ok())
            };
            "recordCorrected" => |this: Receiver<'js>, value: f64, interval: f64| {
                Ok::<_, rquickjs::Error>(this.try_borrow_mut()?.0.record_correct(to_u64(value), to_u64(interval)).is_ok())
            };
            "add" => |this: Receiver<'js>, other: Class<'js, Self>| -> Result<f64> {
                let other = other.try_borrow()?.0.clone();
                Ok(this.try_borrow_mut()?.add(&other))
            };
            "subtract" => |ctx: Ctx<'js>, this: Receiver<'js>, other: Class<'js, Self>| -> Result<()> {
                let other = other.try_borrow()?.0.clone();
                let subtracted = this.try_borrow_mut()?.0.subtract(&other);
                subtracted.map_err(|error| Exception::throw_range(&ctx, &error.to_string()))
            };
            "reset" => |this: Receiver<'js>| -> Result<()> {
                this.try_borrow_mut()?.0.reset();
                Ok(())
            };
            "count" => |this: Receiver<'js>| Ok::<_, rquickjs::Error>(this.try_borrow()?.0.len() as f64);
            "min" => |this: Receiver<'js>| Ok::<_, rquickjs::Error>(this.try_borrow()?.0.min() as f64);
            "max" => |this: Receiver<'js>| Ok::<_, rquickjs::Error>(this.try_borrow()?.0.max() as f64);
            "moment" => |this: Receiver<'js>, order: i32| Ok::<_, rquickjs::Error>(this.try_borrow()?.moment(order));
            "countAt" => |this: Receiver<'js>, value: f64| {
                Ok::<_, rquickjs::Error>(this.try_borrow()?.0.count_at(to_u64(value)) as f64)
            };
            "fractionUpTo" => |this: Receiver<'js>, value: f64| {
                Ok::<_, rquickjs::Error>(this.try_borrow()?.0.quantile_below(to_u64(value)))
            };
            "percentile" => |this: Receiver<'js>, percentile: f64| {
                Ok::<_, rquickjs::Error>(this.try_borrow()?.0.value_at_percentile(percentile) as f64)
            };
            "percentiles" => |this: Receiver<'js>| Ok::<_, rquickjs::Error>(this.try_borrow()?.percentiles());
        );
        Ok(Some(prototype))
    }
}

impl Histogram {
    /// Add the counts of another histogram. Returns how many values do not fit.
    fn add(&mut self, other: &Counts<u64>) -> f64 {
        let mut dropped = 0;
        for step in other.iter_recorded() {
            let count = step.count_at_value();
            if self.0.record_n(step.value_iterated_to(), count).is_err() {
                dropped += count;
            }
        }
        dropped as f64
    }

    /// The mean for order 1, and the central moments for the others.
    fn moment(&self, order: i32) -> f64 {
        let total = self.0.len() as f64;
        let average = |term: &dyn Fn(f64) -> f64| {
            let steps = self.0.iter_recorded();
            steps
                .map(|step| {
                    let value = self.0.median_equivalent(step.value_iterated_to()) as f64;
                    term(value) * step.count_at_value() as f64
                })
                .sum::<f64>()
                / total
        };
        let mean = average(&|value| value);
        if order == 1 {
            mean
        } else {
            average(&|value| (value - mean).powi(order))
        }
    }

    /// Percentiles that halve the distance to 100, each followed by its value.
    fn percentiles(&self) -> Vec<f64> {
        let steps = self.0.iter_quantiles(1);
        steps
            .flat_map(|step| {
                [step.quantile_iterated_to() * 100.0, self.0.lowest_equivalent(step.value_iterated_to()) as f64]
            })
            .collect()
    }
}
