//! O prazo de uma operação do Telegram. O `grammers` não tem tempo máximo: uma conexão que
//! para de responder prendia a coleta (e o laço do worker, que é uma thread só) por tempo
//! indefinido. Aqui a operação é abandonada quando o prazo acaba ou quando pedem para parar;
//! o que já foi baixado e gravado fica.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::{Erro, Resultado};

/// O prazo de uma coleta (a sessão inteira do cliente, não cada chamada).
pub const PRAZO_PADRAO: Duration = Duration::from_secs(10 * 60);

/// De quanto em quanto tempo o prazo e o cancelamento são olhados.
const PASSO: Duration = Duration::from_millis(100);

/// Até quando trabalhar e quem pode pedir para parar antes.
#[derive(Debug, Clone)]
pub struct Limite {
    ate: Instant,
    cancelar: Arc<AtomicBool>,
}

impl Limite {
    /// Vale `prazo` a partir de agora, ou até `cancelar` virar `true`.
    #[must_use]
    pub fn novo(prazo: Duration, cancelar: Arc<AtomicBool>) -> Self {
        Self {
            ate: Instant::now() + prazo,
            cancelar,
        }
    }

    fn conferir(&self) -> Resultado<()> {
        if self.cancelar.load(Ordering::Relaxed) {
            Err(Erro::Cancelado)
        } else if Instant::now() >= self.ate {
            Err(Erro::Prazo)
        } else {
            Ok(())
        }
    }
}

/// Roda `trabalho` até terminar ou o `limite` acabar.
pub(crate) async fn sob_limite<T>(
    trabalho: impl Future<Output = Resultado<T>>,
    limite: &Limite,
) -> Resultado<T> {
    let mut trabalho = pin!(trabalho);
    loop {
        limite.conferir()?;
        if let Ok(r) = tokio::time::timeout(PASSO, &mut trabalho).await {
            return r;
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    fn rodar<T>(trabalho: impl Future<Output = Resultado<T>>, limite: &Limite) -> Resultado<T> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
            .block_on(sob_limite(trabalho, limite))
    }

    #[test]
    fn operacao_que_nunca_responde_estoura_o_prazo() {
        let l = Limite::novo(Duration::from_millis(250), Arc::default());
        let r = rodar(std::future::pending::<Resultado<()>>(), &l);
        assert!(matches!(r, Err(Erro::Prazo)), "{r:?}");
        // Passado o prazo, nenhuma outra operação da mesma sessão começa.
        assert!(matches!(rodar(async { Ok(1) }, &l), Err(Erro::Prazo)));
    }

    #[test]
    fn cancelar_interrompe_antes_do_prazo() {
        let sinal = Arc::new(AtomicBool::new(false));
        let l = Limite::novo(Duration::from_secs(60), Arc::clone(&sinal));
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            sinal.store(true, Ordering::Relaxed);
        });
        let inicio = Instant::now();
        let r = rodar(std::future::pending::<Resultado<()>>(), &l);
        t.join().expect("thread");
        assert!(matches!(r, Err(Erro::Cancelado)), "{r:?}");
        assert!(inicio.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn o_que_termina_a_tempo_passa() {
        let l = Limite::novo(Duration::from_secs(60), Arc::default());
        assert_eq!(rodar(async { Ok(7) }, &l).expect("ok"), 7);
    }
}
