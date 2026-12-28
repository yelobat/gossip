;;; transfers-test.el --- files between devices, in Emacs  -*- lexical-binding: t -*-
;; emacs -Q --batch -L . -l tests/ui-test.el -l tests/blobs-test.el -l tests/transfers-test.el -f ert-run-tests-batch-and-exit

(require 'gossip-transfers)

(defun tf-file (key with mine name state &rest more)
  "What gossipd says about a file; what MORE says comes first."
  (append more
          (list :id key :key key :from (if mine "me" with) :from-name (if mine "me" with) :to (if mine with "me") :to-name (if mine with "me")
                :kind "file" :body name :ts (- ut-now 60) :mine (if mine t :json-false) :state state
                :package (if (string-suffix-p ".tar.gz" name) t :json-false) :size 40000000 :transfer-id (and mine (concat "t-" key)))))

(defmacro tf-with (picture &rest body)
  "Run BODY on the page: mira gets a package, sam (away) waits for one, mira's photos arrive."
  (declare (indent 1))
  `(bl-with ,picture
     (cl-letf (((symbol-function 'gossip-ui--width) (lambda () 112)))
       (gossip-transfers)
       (ut-agents)
       (plist-put (gossip-ui--person "sam") :online :json-false)
       (ut-answer 'file/recent
                  (vector (tf-file "k0" "mira" nil "notes.txt" "here" :paths ["/home/ann/Downloads/notes.txt"] :size 300)
                          (tf-file "k1" "sam" t "release.tar.gz" "waiting" :so-far 0)
                          (tf-file "k2" "mira" nil "photos/ (214 files)" "arriving" :so-far 10000000 :from "mira/bot" :from-name "mira/bot")
                          (tf-file "k3" "mira" t "release.tar.gz" "sending" :so-far 20000000)))
       (gossip-blobs--draw)
       ,@body)))

(defun tf-update (id state sent)
  (ut-note 'transfer/update :id id :state state :sent sent :size 40000000)
  (gossip-blobs--draw))

(ert-deftest tf-files-have-a-page-beside-the-messages ()
  (dolist (picture '(t nil))
    (tf-with picture
      (dolist (s '("Files" "release.tar.gz" "package" "photos" "folder, 214 files, by bot" "50%" "25%" "starts when sam is online" "✓ saved in" "m messages"))
        (ut-sees s))
      ;; Devices only: agents are not where files go.
      (should (equal (sort (mapcar #'gossip-blob--id (gossip-tank--blobs gossip-blobs--tank)) #'string<) '("me" "mira" "sam")))
      ;; The newest is on top.
      (let ((at (mapcar (lambda (s) (string-search s (ut-text))) '("50%" "photos" "starts when"))))
        (should (apply #'< at)))
      (tf-update "t-k3" "sending" 30000000)
      (ut-sees "75%")
      (should-not (ut-take 'file/recent))
      (ut-note 'transfer/arriving :key "k2" :state "arriving" :so-far 24000000 :size 40000000)
      (gossip-blobs--draw)
      (ut-sees "60%")
      ;; Whatever else happens to a file is looked up, once at a time.
      (tf-update "t-k3" "done" 40000000)
      (ut-note 'file/received :from "mira" :from-name "mira" :name "photos" :path "/x/photos")
      (let ((asked (ut-take 'file/recent)))
        (should asked)
        (should-not (ut-take 'file/recent))
        (funcall (nth 2 asked) [])
        (should (ut-take 'file/recent)))
      (ut-type "m")
      (ut-misses "release.tar.gz")
      (should (eq major-mode 'gossip-everyone-mode))
      (ut-type "f")
      (should (eq major-mode 'gossip-transfers-mode))
      (ut-type "q")
      (should-not (derived-mode-p 'gossip-everyone-mode)))))

(ert-deftest tf-a-file-can-be-paused-and-stopped ()
  (tf-with t
    (cl-flet ((id (method) (plist-get (nth 1 (ut-take method)) :id))
              (refuses (key why) (should (string-search why (cadr (should-error (funcall (key-binding (kbd key))) :type 'user-error))))))
      (ut-type "p")
      (should (equal (id 'transfer/pause) "t-k3"))
      (tf-update "t-k3" "paused" 20000000)
      (ut-sees "paused")
      (ut-type "p")
      (should (equal (id 'transfer/resume) "t-k3"))
      ;; Mira's is mira's to stop.
      (ut-type "<down>")
      (dolist (key '("p" "x")) (refuses key "mira/bot sends it"))
      (ut-type "<down> x")
      (should (equal (id 'transfer/stop) "t-k1"))
      (ut-type "<down>")
      (refuses "x" "notes.txt is here already")
      (should-not (or (ut-take 'transfer/pause) (ut-take 'transfer/stop) (ut-take 'transfer/resume))))))

(ert-deftest tf-a-folder-is-packed-and-sent-to-several ()
  (let* ((base (make-temp-file "gossip-form-" t)) (path (expand-file-name "release" base)) (say ""))
    (make-directory path)
    (unwind-protect
        (tf-with t
          (cl-letf (((symbol-function 'read-file-name) (lambda (&rest _) (file-name-as-directory path)))
                    ((symbol-function 'read-string) (lambda (&rest _) say)))
            (should-error (gossip-transfers-send) :type 'user-error)
            (gossip-blobs--choose '("mira" "sam"))
            (ut-type "s")
            (ut-sees "Send to mira and sam")
            (let ((asked (ut-take 'file/look)))
              (should (equal (nth 1 asked) (list :path path)))
              (funcall (nth 2 asked) '(:name "release" :files 9310 :size 1200000000 :kept (:files 412 :size 41000000))))
            (gossip-blobs--draw)
            ;; As a package, without what .gitignore names, unless told otherwise.
            (dolist (s '("9310 files, 1.2 GB" "● one package" "✓ ignored files" "sam is offline and gets it once back")) (ut-sees s))
            (ut-type "TAB SPC")
            (ut-sees "● a folder")
            (ut-misses "ignored files")
            (ut-type "SPC TAB SPC")
            (ut-sees "· ignored files")
            (ut-type "SPC TAB")
            (setq say "Run it and tell me")
            (ut-type "SPC")
            (ut-sees say)
            (ut-type "RET")
            (let ((asked (ut-take 'file/pack)))
              (should (equal (nth 1 asked) (list :path path :ignored t)))
              (ut-note 'file/packing :path path :read 20500000)
              (gossip-blobs--draw)
              (ut-sees "50%")
              ;; A second RET packs nothing twice.
              (ut-type "RET")
              (should-not (ut-take 'file/pack))
              (funcall (nth 2 asked) '(:path "/p/release.tar.gz" :files 412 :size 38000000)))
            (dolist (to '("mira" "sam"))
              (should (equal (nth 1 (ut-take 'blob/send)) (list :to to :path "/p/release.tar.gz")))
              (should (equal (nth 1 (ut-take 'msg/send)) (list :to to :kind "chat" :body say))))
            (should-not (ut-take 'blob/send))
            (ut-misses "Send to")
            ;; As it is; and what is given up while it is being packed is not sent.
            (setq say "")
            (gossip-blobs--choose '("mira"))
            (ut-type "s TAB SPC RET")
            (should (equal (nth 1 (ut-take 'blob/send)) (list :to "mira" :path path)))
            (should-not (ut-take 'msg/send))
            (gossip-blobs--choose '("mira"))
            (ut-type "s RET")
            (let ((asked (ut-take 'file/pack)))
              (ut-type "q")
              (ut-misses "Send to")
              (funcall (nth 2 asked) '(:path "/p/release.tar.gz")))
            (should-not (ut-take 'blob/send))))
      (delete-directory base t))))

(ert-deftest tf-an-offer-shows-what-is-inside-before-anything-is-saved ()
  (tf-with t
    (cl-flet* ((offer ()
                 (ut-note 'file/incoming :id "f9" :from "mira" :from-name "mira" :name "release.tar.gz" :size 38000000)
                 (ut-answer 'file/recent (vector (tf-file "k9" "mira" nil "release.tar.gz" "asked" :offer-id "f9")))
                 (ut-answer 'file/inside
                            '(:files 412 :size 41000000 :programs 2 :links 1 :top "release"
                              :first [(:name "bin/gossipd" :size 21000000 :program t :to nil) (:name "lib/current.so" :size 0 :program :json-false :to "libcore.so")
                                      (:name "\e[2Jevil\nname" :size 1 :program :json-false :to nil)]))
                 (gossip-blobs--draw))
               (answer (accept unpack)
                 (should (equal (nth 1 (ut-take 'file/respond)) (list :id "f9" :accept accept :unpack unpack)))))
      (offer)
      (dolist (s '("mira wants to send you something" "412 files, 2 of them programs, 1 link" "bin/gossipd" "21 MB, program" "→ libcore.so" "and 409 more" "inside release/"
                   "y save" "u save and unpack" "d decline" "U always unpack"))
        (ut-sees s))
      (ut-misses "\e")
      ;; The keys of the list answer nothing by accident.
      (dolist (key '("s" "SPC" "a" "x" "p" "o")) (ignore-errors (funcall (key-binding (kbd key)))))
      (should-not (ut-take 'file/respond))
      (gossip-blobs--choose nil)
      (ut-type "u") (answer t t)
      ;; The next one comes right away: the same key, pressed twice, is not for it.
      (offer) (should-error (gossip-transfers-unpack) :type 'user-error)
      (should-not (ut-take 'file/respond))
      (setq bl-now (+ bl-now 1))
      (ut-type "y") (answer t :json-false)
      (setq bl-now (+ bl-now 1))
      (offer) (ut-type "d") (answer :json-false :json-false)
      ;; From now on without asking: for the device, and this one, too.
      (setq bl-now (+ bl-now 1))
      (offer) (ut-type "U")
      (should (equal (nth 1 (ut-take 'contact/setUnpack)) '(:id "mira" :on t)))
      (answer t t)
      ;; It can wait, too; RET brings it back.
      (offer)
      (ut-type "q")
      (ut-misses "wants to send you")
      (ut-sees "waits for your answer")
      (should-error (gossip-transfers-save) :type 'user-error)
      (ut-type "RET")
      (ut-sees "wants to send you"))))

(ert-deftest tf-one-file-can-be-looked-at-closely ()
  (tf-with t
    (ut-type "RET")
    (should (equal (nth 1 (ut-take 'file/inside)) '(:id "t-k3")))
    (dolist (s '("release.tar.gz → mira" "50%" "of 40 MB" "Way" "direct" "Sent by" "you, ")) (ut-sees s))
    (cl-loop for i from 1 to 8 do
             (setq bl-now (+ bl-now 0.5))
             (tf-update "t-k3" "sending" (+ 20000000 (* i 1000000))))
    (ut-sees "2 MB/s, 6 s")
    (ut-sees "▇")
    (ut-type "q")
    (ut-sees "photos")
    ;; Where it was saved can be opened.
    (let (shown)
      (cl-letf (((symbol-function 'dired-jump) (lambda (_other file) (setq shown file))) ((symbol-function 'file-exists-p) #'always))
        (ut-type "<down> <down> <down> o"))
      (should (equal shown "/home/ann/Downloads/notes.txt")))))

;; Nor is anything offered that cannot be done.
(ert-deftest tf-only-what-can-be-done-to-a-file-is-offered ()
  (tf-with t
    (ut-sees "p pause   x stop")
    (tf-update "t-k3" "paused" 20000000)
    (ut-sees "p go on   x stop")
    (ut-type "RET")
    (ut-misses "open where it is")
    (ut-type "q <down>")
    (ut-misses "p pause")
    (ut-misses "x stop")
    ;; An unpacked package has no size, and what is inside is counted once.
    (gossip-transfers--set (vector (tf-file "k5" "mira" nil "release.tar.gz" "here" :paths ["/d/release"] :unpacked t :size nil :offer-id "f1")))
    (gossip-transfers-look)
    (ut-answer 'file/inside '(:files 2 :size 9 :programs 0 :links 1 :top "release"
                              :first [(:name "a.so" :size 0 :program :json-false :to "b.so") (:name "b.so" :size 9 :program :json-false :to nil)]))
    (gossip-blobs--draw)
    (ut-sees "100%")
    (ut-sees "o open where it is")
    (dolist (no '("0 B" "0B" "more" "p pause" "x stop")) (ut-misses no))))

;; For a device, whether it has sent something or not; and it can be undone.
(ert-deftest tf-unpacking-without-being-asked-is-turned-on-and-off ()
  (tf-with t
    (ut-type "U")                       ; whom the picked one goes to
    (should (equal (nth 1 (ut-take 'contact/setUnpack)) '(:id "mira" :on t)))
    (gossip-blobs--choose '("sam"))
    (ut-type "U")
    (should (equal (nth 1 (ut-take 'contact/setUnpack)) '(:id "sam" :on t)))
    (setcdr (last (gossip-ui--person "sam")) (list :unpacks t))
    (gossip-blobs--draw)
    (ut-sees "its packages are unpacked")
    (ut-type "U")
    (should (equal (nth 1 (ut-take 'contact/setUnpack)) '(:id "sam" :on :json-false)))
    (gossip-blobs--choose '("sam" "mira"))
    (should-error (gossip-transfers-always-unpack) :type 'user-error)))

;; `x' is for good, so what it stops never changes under the cursor.
(ert-deftest tf-the-cursor-stays-on-a-file-when-another-comes ()
  (tf-with t
    (gossip-transfers--set (vector (tf-file "k3" "mira" t "release.tar.gz" "sending" :so-far 20000000) (tf-file "k9" "sam" t "new.txt" "sending")))
    (gossip-blobs--draw)
    (ut-type "x")
    (should (equal (nth 1 (ut-take 'transfer/stop)) '(:id "t-k3")))))

(ert-deftest tf-what-went-wrong-with-a-file-is-said ()
  (tf-with t
    (gossip-transfers--set
     (vector (tf-file "k3" "mira" t "sent.tar.gz" "done")
             (tf-file "k5" "mira" nil "release.tar.gz" "here" :paths ["/d/release"] :unpacked t :left-out ["a.so: it leads out of the package, or nowhere" "b: x" "c: y"])
             (tf-file "k6" "mira" nil "whole.tar.gz" "here" :paths ["/d/whole.tar.gz"] :unpacked :json-false)
             (tf-file "k7" "mira" nil "lost.tar.gz" "missing")))
    (gossip-blobs--draw)
    (dolist (s '("✓ unpacked, 3 left out, in /d" "not saved")) (ut-sees s))
    (cl-letf (((symbol-function 'message) (lambda (&rest what) (setq what (apply #'format what)) (should (string-search "3 things in it were left out" what)))))
      (gossip--handle-file-received '(:from "mira" :from-name "mira" :name "release.tar.gz" :path "/d/release" :left-out ["a" "b" "c"])))
    ;; The cursor is on the one that is done, of which nothing is left here.
    (ut-type "RET")
    (should-not (ut-take 'file/inside))
    (ut-type "q <up> RET")
    (ut-sees "a.so: it leads out")
    (should-not (ut-take 'file/inside))
    ;; One that was saved is looked into where it is.
    (ut-type "q <up> RET")
    (let ((asked (ut-take 'file/inside)))
      (should (equal (nth 1 asked) '(:path "/d/whole.tar.gz")))
      (funcall (nth 3 asked) '(:message "it is broken")))
    (gossip-blobs--draw)
    (ut-sees "Cannot look inside: it is broken")))

;; Both ways at once: each keeps to its side, so that both can be seen.
(ert-deftest tf-what-goes-and-what-comes-pass-side-by-side ()
  (tf-with t
    (dotimes (i 40)
      (let ((all (gossip-transfers--under-way (* i 0.05))))
        (should (= (length all) 11))
        (dolist (a all)
          (dolist (b all)
            (when (and (equal (car a) "me") (equal (car b) "mira"))
              (should (or (>= (abs (- (nth 1 a) (nth 1 b))) 1.2) (>= (abs (- (nth 2 a) (nth 2 b))) 1.2))))))))))

;; Pieces travel while something is on its way, and only then.
(ert-deftest tf-files-move-only-while-one-is-on-its-way ()
  (tf-with t
    (bl-go 20)
    (bl-shows ">50%<")
    (bl-shows ">25%<")
    (should (< (gossip-blobs--next) 0.3))
    (let ((one (bl-svg)))
      (setq bl-now (+ bl-now 0.3))
      (gossip-blobs--draw)
      (should-not (equal one (bl-svg))))
    (tf-update "t-k3" "paused" 20000000)
    (ut-note 'transfer/arriving :key "k2" :state "waiting" :so-far 24000000 :size 40000000)
    (bl-go 15)
    (should-not (gossip-blobs--next))
    (let ((one (bl-svg)))
      (setq bl-now (+ bl-now 0.3))
      (gossip-blobs--draw)
      (should (equal one (bl-svg))))
    ;; Nor without animation; how far it is shows all the same.
    (tf-update "t-k3" "sending" 20000000)
    (setq gossip-animate nil)
    (bl-go 1)
    (should-not (gossip-blobs--next))
    (bl-shows ">50%<")))

(ert-deftest tf-odd-files-break-nothing ()
  (dolist (picture '(t nil))
    (tf-with picture
      (dolist (width '(112 80 30))
        (cl-letf (((symbol-function 'gossip-ui--width) (lambda () width)))
          (dolist (state '("sending" "arriving" "asked" "no such state" "failed" "coming"))
            (setq gossip-transfers--look nil)
            (gossip-transfers--set (vector (tf-file "a" "sam" t "日本語 <&>'\" (3 files)" state :size 0 :so-far 9 :offer-id "x")
                                           (tf-file "b" "nobody" nil "" state :size nil :so-far (expt 2 60) :error "\e[2J")))
            (gossip-blobs--draw)
            (should-not (string-search "cannot draw" (or (current-message) "")))
            (gossip-transfers-look)
            (gossip-blobs--draw)
            (ut-misses "\e")))))))

(ert-deftest tf-an-older-gossipd-is-said-once ()
  (bl-with nil
    (gossip-transfers)
    (funcall (nth 3 (ut-take 'file/recent)) '(:message "unknown method file/recent"))
    (gossip-blobs--draw)
    (ut-sees "This needs a newer gossipd")))
